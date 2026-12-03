//! What `rwv doctor --fix` repairs is stated in one place —
//! `CheckViolation::fix_disposition` — and every other statement of it is
//! compared against that one here.
//!
//! The regression this exists for: the set was spelled six ways, with nothing
//! comparing any two of them. The `--fix` flag help named nine arms, the
//! `rwv explain doctor` page named thirteen, `docs/reference/cli.md` named
//! five, and the code ran nineteen. Two of the doc comments on the finding
//! types were provably wrong at the same time — `CheckViolation`'s
//! `WorkweaveTreeIntegrity` said "the other three sub-kinds are report-only"
//! about an enum that had grown to eight sub-kinds of which three are
//! auto-fixable, and `BranchDisciplineKind` called its whole (a) grouping
//! report-only after one member of it became consent-gated. Every one of
//! those was green.
//!
//! Three of the six spellings were operator-facing prose that enumerated the
//! set from memory. Those were deleted rather than pinned: they now point at
//! `docs/reference/doctor-findings.md`, which is the one prose enumeration
//! left and the one this file checks. A list nobody has to maintain cannot
//! drift.
//!
//! Two instruments, because the two survivors fail differently:
//!
//!   1. **The published page disagrees with the register.** Every entry on
//!      that page opens with an Auto-fixable / Report-only / Report-only by
//!      default mark, and the mark must equal what `fix_disposition` returns
//!      for the finding it is keyed to — in both directions, so a page entry
//!      for a finding that no longer exists is reported too.
//!   2. **A doc comment on the finding type contradicts the register.** A
//!      variant doc may explain what a repair does and why one is withheld;
//!      it may not state a disposition the register disagrees with, and a
//!      variant that owns sub-kinds may not state one at all, because the
//!      disposition is per sub-kind and a claim about a set is what went
//!      stale twice.
//!
//! Both instruments take their corpus from `tests/common/doctor_corpus.rs`,
//! whose `case_token` matches exhaustively — so a finding added without a
//! sample stops this file compiling, and `fix_disposition` itself does not
//! compile until the new finding's disposition is declared.
//!
//! **Residue** — what these do *not* cover:
//!
//!   - The register is a declaration, not a recording of what the repair
//!     functions do. `apply_finding_repairs` is held to it at runtime (it
//!     cannot act on a finding the register calls report-only). The two
//!     passes that repair workspace state before collection name no finding
//!     at all — instrument 4 below is what binds their repair announcements
//!     to the register, so an arm added there for a report-only finding is a
//!     red test rather than dead code. What instrument 4 keys on is the
//!     `[fixed]` announcement, so an arm that repairs *silently* is invisible
//!     to it — the announcement is the operator-visible claim of repair, and
//!     a repair without one is a different defect than the one bound here.
//!   - Findings with no `CheckViolation` variant — surfacing symlinks,
//!     integration-content drift, member incompatibilities — carry no
//!     disposition here. Their Summary index rows are checked against
//!     `IssueKind::fix_scope`, a per-kind register that says whether `--fix`
//!     may ever repair the kind, not whether a given pass does: a
//!     `Per finding` kind raised only by a pass `--fix` never partitions
//!     reads green. Their per-kind entries are unchecked; their two repair
//!     announcements are bound in instrument 4 as explicit no-variant
//!     boundaries.
//!   - A doc comment that describes a repair without naming a disposition
//!     ("`--fix` retracts it") is not read as a claim, so it cannot be
//!     reported as a wrong one.

use crate::common;

use common::doctor_corpus::{case_token, corpus, issue_corpus, issue_kind_token};
use repoweave::check::FixDisposition;
use repoweave::integration::{IssueFixScope, Severity};
use std::collections::{BTreeMap, BTreeSet};

const PAGE_PATH: &str = "docs/reference/doctor-findings.md";
const PAGE: &str = include_str!("../../docs/reference/doctor-findings.md");
const CHECK_RS: &str = include_str!("../../src/check.rs");

/// Token → disposition, straight off the register, for every finding the
/// corpus can build.
fn register() -> BTreeMap<String, FixDisposition> {
    corpus()
        .iter()
        .map(|v| (case_token(v), v.fix_disposition()))
        .collect()
}

fn describe(d: FixDisposition) -> String {
    match d {
        FixDisposition::Auto => "Auto-fixable".to_string(),
        FixDisposition::Consented(flag) => format!("Report-only by default ({flag})"),
        FixDisposition::ReportOnly => "Report-only".to_string(),
        FixDisposition::Migrate => "Migrated by `rwv doctor --migrate`".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Instrument 1: the published page against the register
// ---------------------------------------------------------------------------

/// The marks an entry may open with. Anything else in that position is
/// reported: a mark the reader has to interpret is one the check cannot.
fn mark(tag: &str) -> Option<Option<FixDisposition>> {
    Some(match tag {
        "Warning" | "Error" => None,
        "Auto-fixable" => Some(FixDisposition::Auto),
        "Report-only" => Some(FixDisposition::ReportOnly),
        "Migrated by `rwv doctor --migrate`" => Some(FixDisposition::Migrate),
        // The flag is checked against the register's own, from the body.
        "Report-only by default" => Some(FixDisposition::Consented("")),
        _ => return None,
    })
}

/// One `###` or `####` heading and the prose under it.
struct Section {
    level: usize,
    token: String,
    line: usize,
    /// `None` when the section's first prose line is not a bold span.
    opening: Option<String>,
    sealed: bool,
    body: String,
}

fn sections(page: &str) -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    for (i, line) in page.lines().enumerate() {
        let heading = line
            .strip_prefix("#### ")
            .map(|rest| (4, rest))
            .or_else(|| line.strip_prefix("### ").map(|rest| (3, rest)));
        if let Some((level, title)) = heading {
            let token = title
                .split('`')
                .nth(1)
                .map(str::to_string)
                .unwrap_or_default();
            out.push(Section {
                level,
                token,
                line: i + 1,
                opening: None,
                sealed: false,
                body: String::new(),
            });
            continue;
        }
        let Some(current) = out.last_mut() else {
            continue;
        };
        if !current.sealed && !line.trim().is_empty() {
            current.opening = line
                .strip_prefix("**")
                .and_then(|r| r.split("**").next())
                .map(str::to_string);
            current.sealed = true;
        }
        current.body.push_str(line);
        current.body.push('\n');
    }
    out
}

/// A finding entry on the page: its token, the mark it opens with, and the
/// prose that must name the consent flag when the mark is a consented one.
struct Entry {
    disposition: FixDisposition,
    line: usize,
    body: String,
}

/// Read the page into `token -> Entry`, reporting anything the mark
/// vocabulary does not cover.
fn read_page(page: &str) -> (BTreeMap<String, Entry>, Vec<String>) {
    let mut entries: BTreeMap<String, Entry> = BTreeMap::new();
    let mut problems = Vec::new();
    let mut parent: Option<(String, Option<FixDisposition>)> = None;

    for section in sections(page) {
        let declared = match &section.opening {
            None => None,
            Some(span) => {
                let mut found = None;
                for tag in span.split('.').map(str::trim).filter(|t| !t.is_empty()) {
                    match mark(tag) {
                        Some(Some(d)) => found = Some(d),
                        Some(None) => {}
                        None => problems.push(format!(
                            "{PAGE_PATH}:{}: `{}` opens with `{tag}`, which is not one of the \
                             three marks — an entry whose disposition has to be interpreted \
                             cannot be compared to the code",
                            section.line, section.token
                        )),
                    }
                }
                found
            }
        };

        let key = match section.level {
            3 => {
                parent = Some((section.token.clone(), declared));
                section.token.clone()
            }
            _ => {
                let Some((kind, inherited)) = parent.clone() else {
                    problems.push(format!(
                        "{PAGE_PATH}:{}: `{}` is a sub-kind with no enclosing finding heading",
                        section.line, section.token
                    ));
                    continue;
                };
                if declared.is_none() && inherited.is_none() {
                    problems.push(format!(
                        "{PAGE_PATH}:{}: `{kind}/{}` declares no mark and its finding heading \
                         declares none to inherit",
                        section.line, section.token
                    ));
                    continue;
                }
                format!("{kind}/{}", section.token)
            }
        };

        let Some(disposition) = declared else {
            continue;
        };
        if let Some(previous) = entries.insert(
            key.clone(),
            Entry {
                disposition,
                line: section.line,
                body: section.body,
            },
        ) {
            problems.push(format!(
                "{PAGE_PATH}:{}: `{key}` is documented twice (also at line {})",
                section.line, previous.line
            ));
        }
    }
    (entries, problems)
}

/// Compare the page against the register in both directions.
fn page_gaps(page: &str, register: &BTreeMap<String, FixDisposition>) -> Vec<String> {
    let (entries, mut gaps) = read_page(page);
    let mut reached: BTreeSet<String> = BTreeSet::new();

    for (token, expected) in register {
        let kind = token.split('/').next().unwrap_or(token);
        let Some((key, entry)) = entries
            .get_key_value(token)
            .or_else(|| entries.get_key_value(kind))
        else {
            gaps.push(format!(
                "{token}: the code says {}, and {PAGE_PATH} has no entry for it",
                describe(*expected)
            ));
            continue;
        };
        reached.insert(key.clone());

        let agrees = match (entry.disposition, expected) {
            (FixDisposition::Auto, FixDisposition::Auto) => true,
            (FixDisposition::ReportOnly, FixDisposition::ReportOnly) => true,
            (FixDisposition::Migrate, FixDisposition::Migrate) => true,
            (FixDisposition::Consented(_), FixDisposition::Consented(flag)) => {
                if entry.body.contains(flag) {
                    true
                } else {
                    gaps.push(format!(
                        "{token}: {PAGE_PATH}:{} marks it Report-only by default without \
                         naming `{flag}`, the flag that repairs it",
                        entry.line
                    ));
                    true
                }
            }
            _ => false,
        };
        if !agrees {
            gaps.push(format!(
                "{token}: the code says {}, {PAGE_PATH}:{} says {}",
                describe(*expected),
                entry.line,
                describe(entry.disposition)
            ));
        }
    }

    for (key, entry) in &entries {
        if !reached.contains(key) {
            gaps.push(format!(
                "{PAGE_PATH}:{}: `{key}` is documented as {}, and no finding carries that \
                 token — the entry outlived the code",
                entry.line,
                describe(entry.disposition)
            ));
        }
    }
    gaps
}

#[test]
fn the_published_page_marks_every_finding_the_way_the_code_repairs_it() {
    let gaps = page_gaps(PAGE, &register());
    assert!(
        gaps.is_empty(),
        "{PAGE_PATH} and `CheckViolation::fix_disposition` disagree:\n  {}",
        gaps.join("\n  ")
    );
}

#[test]
fn the_page_walk_actually_reads_the_page() {
    let (entries, problems) = read_page(PAGE);
    assert!(
        problems.is_empty(),
        "the page walk reported constructs it could not classify:\n  {}",
        problems.join("\n  ")
    );
    assert!(
        entries.len() >= 40,
        "the page parser recovered only {} entries — a parser that reads nothing \
         agrees with every register",
        entries.len()
    );
    let register = register();
    assert!(
        register.len() >= 50,
        "the register walk yielded only {} findings",
        register.len()
    );
    let auto = register
        .values()
        .filter(|d| matches!(d, FixDisposition::Auto))
        .count();
    let consented = register
        .values()
        .filter(|d| matches!(d, FixDisposition::Consented(_)))
        .count();
    assert!(
        auto >= 15,
        "only {auto} findings are auto-fixable; the register has stopped classifying"
    );
    assert_eq!(
        consented, 8,
        "the findings repaired behind a consent flag are pinned at 8; got {consented}"
    );
    for expected in [
        "record-drift/safe-to-fix",
        "alignment/on-branch",
        "workweave-tree-integrity/unregistered-workweave",
        "op-stopped",
    ] {
        assert!(
            register.contains_key(expected),
            "the corpus must carry a `{expected}` sample"
        );
    }
}

#[test]
fn the_page_check_reports_a_mark_that_drifted_from_the_code() {
    let register = register();

    // The page arrives CRLF under an eol-smudging checkout; the seeded edit
    // targets content, not line endings.
    let page = PAGE.replace("\r\n", "\n");
    let flipped = page.replace(
        "#### `redundant`\n\n**Warning. Auto-fixable.**",
        "#### `redundant`\n\n**Warning. Report-only.**",
    );
    assert_ne!(flipped, page, "the seeded edit matched nothing");
    let gaps = page_gaps(&flipped, &register);
    assert!(
        gaps.iter()
            .any(|g| g.starts_with("orphaned-starting-state/redundant:")
                && g.contains("Report-only")),
        "a mark flipped away from the code must be reported; got:\n  {}",
        gaps.join("\n  ")
    );

    let dropped = PAGE.replace("### `pin`", "### `not-a-finding`");
    assert_ne!(dropped, PAGE, "the seeded edit matched nothing");
    let gaps = page_gaps(&dropped, &register);
    assert!(
        gaps.iter().any(|g| g.starts_with("pin/")),
        "a finding the page stops documenting must be reported; got:\n  {}",
        gaps.join("\n  ")
    );
    assert!(
        gaps.iter().any(|g| g.contains("`not-a-finding/")),
        "an entry for a finding that does not exist must be reported; got:\n  {}",
        gaps.join("\n  ")
    );

    let unmarked = PAGE.replace(
        "**Warning. Report-only.** A `.rwv-op` file",
        "**Warning. Left alone.** A `.rwv-op` file",
    );
    assert_ne!(unmarked, PAGE, "the seeded edit matched nothing");
    let gaps = page_gaps(&unmarked, &register);
    assert!(
        gaps.iter().any(|g| g.contains("`Left alone`")),
        "a mark outside the vocabulary must be reported rather than skipped; got:\n  {}",
        gaps.join("\n  ")
    );

    let unflagged = PAGE.replace("rwv doctor --fix --abandon-lost-pins", "rwv doctor --fix");
    assert_ne!(unflagged, PAGE, "the seeded edit matched nothing");
    let gaps = page_gaps(&unflagged, &register);
    assert!(
        gaps.iter().any(
            |g| g.starts_with("workweave-drift/dangling-link-unfetched:")
                && g.contains("--abandon-lost-pins")
        ),
        "a consented entry that stops naming its flag must be reported; got:\n  {}",
        gaps.join("\n  ")
    );
}

// ---------------------------------------------------------------------------
// Instrument 1b: the Summary index table and the sub_kind list
// ---------------------------------------------------------------------------
//
// Two more hand-kept copies on the same page, read by nothing until now: the
// `## Summary index` table's Severity and `--fix` columns for violations, its
// kind column for issues, and the "These kinds carry a `sub_kind`" sentence
// just above both.
//
// Each table is checked for value agreement against its register: the
// violations table's Severity and `--fix` columns against `severity` and
// `fix_disposition`, the issues table's kind column against `IssueKind`'s
// exhaustive set and its `--fix` cell against `IssueKind::fix_scope`.

const SUMMARY_VIOLATIONS_HEADER: &str =
    "| `kind` (and `sub_kind` where applicable) | Severity | `--fix` disposition |";
const SUMMARY_ISSUES_HEADER: &str = "| `kind` | `--fix` |";

/// Token → severity, straight off `CheckViolation::severity`, which both the
/// text report and `--json`'s exit code read.
fn severity_register() -> BTreeMap<String, Severity> {
    corpus()
        .iter()
        .map(|v| (case_token(v), v.severity()))
        .collect()
}

fn severity_text(s: Severity) -> &'static str {
    match s {
        Severity::Warning => "Warning",
        Severity::Error => "Error",
    }
}

/// One expanded entry from a Summary-index violations row: the row's kind,
/// or `kind/sub_kind` for each sub-kind the row names. A row naming three
/// sub-kinds produces three entries, one per `(kind, sub_kind)` pair, all
/// sharing that row's severity and `--fix` cell and line number.
struct SummaryViolationEntry {
    token: String,
    severity: String,
    fix: String,
    line: usize,
}

/// Backtick-quoted spans in a Summary-index kind column are, in order, the
/// kind and then zero or more sub-kinds — true whether they are written
/// `(sub1, sub2)` or `/ sub1, sub2`, since the grouping punctuation itself
/// never sits inside a backtick span.
fn quoted_spans(col: &str) -> Vec<&str> {
    col.split('`').skip(1).step_by(2).collect()
}

fn summary_violation_rows(page: &str) -> Vec<SummaryViolationEntry> {
    let lines: Vec<&str> = page.lines().collect();
    let header = lines
        .iter()
        .position(|l| *l == SUMMARY_VIOLATIONS_HEADER)
        .unwrap_or_else(|| panic!("{PAGE_PATH}: the violations Summary index header is missing"));
    let mut out = Vec::new();
    let mut i = header + 2; // skip the header row and its `|---|` separator
    while let Some(line) = lines.get(i).copied() {
        if !line.starts_with('|') {
            break;
        }
        let cols: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
        assert_eq!(
            cols.len(),
            3,
            "{PAGE_PATH}:{}: expected 3 columns in the violations table, got {}: {line:?}",
            i + 1,
            cols.len()
        );
        let quoted = quoted_spans(cols[0]);
        let Some((kind, subs)) = quoted.split_first() else {
            panic!(
                "{PAGE_PATH}:{}: no backtick-quoted kind in {:?}",
                i + 1,
                cols[0]
            );
        };
        let severity = cols[1].to_string();
        let fix = cols[2].to_string();
        if subs.is_empty() {
            out.push(SummaryViolationEntry {
                token: (*kind).to_string(),
                severity,
                fix,
                line: i + 1,
            });
        } else {
            for sub in subs {
                out.push(SummaryViolationEntry {
                    token: format!("{kind}/{sub}"),
                    severity: severity.clone(),
                    fix: fix.clone(),
                    line: i + 1,
                });
            }
        }
        i += 1;
    }
    out
}

/// Whether a Summary-index `--fix` cell agrees with `expected`. `None` when
/// the cell is not one of the three spellings the vocabulary allows (mirrors
/// `mark`, above, applied to the table's own wording instead of a per-entry
/// heading's).
fn fix_cell_agrees(text: &str, expected: FixDisposition) -> Option<bool> {
    if text == "Auto-fixable" {
        return Some(matches!(expected, FixDisposition::Auto));
    }
    if text == "Report-only" {
        return Some(matches!(expected, FixDisposition::ReportOnly));
    }
    if text == "Migrated by `rwv doctor --migrate`" {
        return Some(matches!(expected, FixDisposition::Migrate));
    }
    if let Some(rest) = text.strip_prefix("Report-only by default (`") {
        let flag = rest.trim_end_matches("`)");
        return Some(match expected {
            FixDisposition::Consented(f) => flag == f,
            _ => false,
        });
    }
    None
}

fn summary_violation_gaps(
    page: &str,
    register: &BTreeMap<String, FixDisposition>,
    severities: &BTreeMap<String, Severity>,
) -> Vec<String> {
    let mut gaps = Vec::new();
    let mut reached: BTreeSet<String> = BTreeSet::new();
    for row in summary_violation_rows(page) {
        reached.insert(row.token.clone());
        match severities.get(&row.token) {
            None => gaps.push(format!(
                "{PAGE_PATH}:{}: `{}` is not a finding the register knows",
                row.line, row.token
            )),
            Some(actual) => {
                let actual_text = severity_text(*actual);
                if actual_text != row.severity {
                    gaps.push(format!(
                        "{PAGE_PATH}:{}: `{}` severity says {}, the code says {actual_text}",
                        row.line, row.token, row.severity
                    ));
                }
            }
        }
        if let Some(expected) = register.get(&row.token) {
            match fix_cell_agrees(&row.fix, *expected) {
                Some(true) => {}
                Some(false) => gaps.push(format!(
                    "{PAGE_PATH}:{}: `{}` --fix says {}, the code says {}",
                    row.line,
                    row.token,
                    row.fix,
                    describe(*expected)
                )),
                None => gaps.push(format!(
                    "{PAGE_PATH}:{}: `{}` --fix cell `{}` is not one of the three marks",
                    row.line, row.token, row.fix
                )),
            }
        }
    }
    for token in register.keys() {
        if !reached.contains(token) {
            gaps.push(format!(
                "{token}: the code defines it and the Summary index table has no row for it"
            ));
        }
    }
    gaps
}

struct SummaryIssueEntry {
    token: String,
    fix: String,
    line: usize,
}

fn summary_issue_rows(page: &str) -> Vec<SummaryIssueEntry> {
    let lines: Vec<&str> = page.lines().collect();
    let header = lines
        .iter()
        .position(|l| *l == SUMMARY_ISSUES_HEADER)
        .unwrap_or_else(|| panic!("{PAGE_PATH}: the issues Summary index header is missing"));
    let mut out = Vec::new();
    let mut i = header + 2;
    while let Some(line) = lines.get(i).copied() {
        if !line.starts_with('|') {
            break;
        }
        let cols: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
        assert_eq!(
            cols.len(),
            2,
            "{PAGE_PATH}:{}: expected 2 columns in the issues table, got {}: {line:?}",
            i + 1,
            cols.len()
        );
        let quoted = quoted_spans(cols[0]);
        let kind = quoted.first().unwrap_or_else(|| {
            panic!(
                "{PAGE_PATH}:{}: no backtick-quoted kind in {:?}",
                i + 1,
                cols[0]
            )
        });
        out.push(SummaryIssueEntry {
            token: (*kind).to_string(),
            fix: cols[1].to_string(),
            line: i + 1,
        });
        i += 1;
    }
    out
}

/// Token → `IssueKind::fix_scope`, for every kind the issue corpus builds.
fn issue_fix_register() -> BTreeMap<String, IssueFixScope> {
    issue_corpus()
        .iter()
        .map(|issue| (issue_kind_token(&issue.kind), issue.kind.fix_scope()))
        .collect()
}

fn issue_fix_cell(scope: IssueFixScope) -> &'static str {
    match scope {
        IssueFixScope::PerFinding => "Per finding",
        IssueFixScope::Never => "Never",
    }
}

/// The issues table's kind column against `IssueKind`'s exhaustive set, and
/// its `--fix` cell against `IssueKind::fix_scope`.
fn summary_issue_gaps(page: &str, register: &BTreeMap<String, IssueFixScope>) -> Vec<String> {
    let mut gaps = Vec::new();
    let mut reached: BTreeSet<String> = BTreeSet::new();
    for row in summary_issue_rows(page) {
        match register.get(&row.token) {
            None => gaps.push(format!(
                "{PAGE_PATH}:{}: `{}` names no `IssueKind`",
                row.line, row.token
            )),
            Some(scope) if row.fix == "Per finding" || row.fix == "Never" => {
                let expected = issue_fix_cell(*scope);
                if row.fix != expected {
                    gaps.push(format!(
                        "{PAGE_PATH}:{}: `{}` --fix says {}, the code says {expected}",
                        row.line, row.token, row.fix
                    ));
                }
            }
            Some(_) => gaps.push(format!(
                "{PAGE_PATH}:{}: `{}` --fix cell `{}` is not `Per finding` or `Never`",
                row.line, row.token, row.fix
            )),
        }
        reached.insert(row.token.clone());
    }
    for token in register.keys() {
        if !reached.contains(token) {
            gaps.push(format!(
                "{token}: `IssueKind` defines it and the issues Summary index table has no \
                 row for it"
            ));
        }
    }
    gaps
}

#[test]
fn the_summary_index_agrees_with_the_register() {
    let gaps = summary_violation_gaps(PAGE, &register(), &severity_register());
    assert!(
        gaps.is_empty(),
        "{PAGE_PATH}'s Summary index (violations) disagrees with the code:\n  {}",
        gaps.join("\n  ")
    );

    let gaps = summary_issue_gaps(PAGE, &issue_fix_register());
    assert!(
        gaps.is_empty(),
        "{PAGE_PATH}'s Summary index (issues) disagrees with `IssueKind`:\n  {}",
        gaps.join("\n  ")
    );
}

#[test]
fn the_summary_index_check_reports_a_drifted_cell() {
    let register = register();
    let page = PAGE.replace("\r\n", "\n");
    let severities = severity_register();
    const ROW: &str = "| [`orphaned-clone`](#orphaned-clone) | Error | Report-only |";

    let wrong_severity = page.replacen(
        ROW,
        "| [`orphaned-clone`](#orphaned-clone) | Warning | Report-only |",
        1,
    );
    assert_ne!(wrong_severity, page, "the seeded edit matched nothing");
    let gaps = summary_violation_gaps(&wrong_severity, &register, &severities);
    assert!(
        gaps.iter()
            .any(|g| g.contains("`orphaned-clone` severity says Warning, the code says Error")),
        "a flipped severity cell must be reported; got:\n  {}",
        gaps.join("\n  ")
    );

    let wrong_fix = page.replacen(
        ROW,
        "| [`orphaned-clone`](#orphaned-clone) | Error | Auto-fixable |",
        1,
    );
    assert_ne!(wrong_fix, page, "the seeded edit matched nothing");
    let gaps = summary_violation_gaps(&wrong_fix, &register, &severities);
    assert!(
        gaps.iter()
            .any(|g| g
                .contains("`orphaned-clone` --fix says Auto-fixable, the code says Report-only")),
        "a flipped --fix cell must be reported; got:\n  {}",
        gaps.join("\n  ")
    );

    let dropped_row = page.replacen(&format!("{ROW}\n"), "", 1);
    assert_ne!(dropped_row, page, "the seeded edit matched nothing");
    let gaps = summary_violation_gaps(&dropped_row, &register, &severities);
    assert!(
        gaps.iter()
            .any(|g| g.starts_with("orphaned-clone:") && g.contains("no row for it")),
        "a finding dropped from the table must be reported; got:\n  {}",
        gaps.join("\n  ")
    );
}

/// `--json`'s `safe_to_fix` is the register's answer, not the minted field's:
/// every kind is minted safe here, and only a `Per finding` kind may reach
/// the wire that way.
#[test]
fn the_wire_safe_to_fix_is_what_fix_will_do() {
    for issue in issue_corpus() {
        assert!(issue.safe_to_fix, "the corpus mints every kind safe");
        let token = issue_kind_token(&issue.kind);
        let permitted = issue.kind.fix_scope() == IssueFixScope::PerFinding;
        let wire = repoweave::check::IssueOutput::from_issue(issue).safe_to_fix;
        assert_eq!(
            wire,
            permitted,
            "`{token}`: --json says safe_to_fix: {wire}, --fix would {}act on it",
            if permitted { "" } else { "not " }
        );
    }
}

#[test]
fn the_issues_summary_index_check_reports_a_drifted_row() {
    const ROW: &str = "| [`managed-file-missing`](#managed-file-missing) | Per finding |";
    let register = issue_fix_register();

    let renamed = PAGE.replacen(
        ROW,
        "| [`managed-file-absent`](#managed-file-missing) | Per finding |",
        1,
    );
    assert_ne!(renamed, PAGE, "the seeded edit matched nothing");
    let gaps = summary_issue_gaps(&renamed, &register);
    assert!(
        gaps.iter()
            .any(|g| g.contains("`managed-file-absent` names no `IssueKind`")),
        "a kind the issues table invents must be reported; got:\n  {}",
        gaps.join("\n  ")
    );
    assert!(
        gaps.iter()
            .any(|g| g.starts_with("managed-file-missing:") && g.contains("no row for it")),
        "the real kind it stopped naming must be reported missing too; got:\n  {}",
        gaps.join("\n  ")
    );

    let flipped = PAGE.replacen(
        ROW,
        "| [`managed-file-missing`](#managed-file-missing) | Never |",
        1,
    );
    assert_ne!(flipped, PAGE, "the seeded edit matched nothing");
    let gaps = summary_issue_gaps(&flipped, &register);
    assert!(
        gaps.iter()
            .any(|g| g
                .contains("`managed-file-missing` --fix says Never, the code says Per finding")),
        "a flipped --fix cell must be reported; got:\n  {}",
        gaps.join("\n  ")
    );

    let unvocab = PAGE.replacen(
        ROW,
        "| [`managed-file-missing`](#managed-file-missing) | Sometimes |",
        1,
    );
    assert_ne!(unvocab, PAGE, "the seeded edit matched nothing");
    let gaps = summary_issue_gaps(&unvocab, &register);
    assert!(
        gaps.iter()
            .any(|g| g.contains("`managed-file-missing` --fix cell `Sometimes`")),
        "a --fix cell outside the two-word vocabulary must be reported; got:\n  {}",
        gaps.join("\n  ")
    );
}

/// The kinds the committed schema actually marks with a `sub_kind` property,
/// derived from every `oneOf` arm of `ViolationOutput` rather than
/// hand-listed — a `kind` whose shape gains or loses the property moves this
/// set without anyone updating it by hand.
fn kinds_carrying_sub_kind() -> BTreeSet<String> {
    let schema = common::json_schema::committed_schema("doctor");
    let one_of = schema["definitions"]["ViolationOutput"]["oneOf"]
        .as_array()
        .expect("ViolationOutput must be a `oneOf` schema");
    let mut out = BTreeSet::new();
    for variant in one_of {
        let props = variant["properties"]
            .as_object()
            .expect("every violation variant declares `properties`");
        if !props.contains_key("sub_kind") {
            continue;
        }
        let kind_enum = props["kind"]["enum"].as_array().unwrap_or_else(|| {
            panic!("a sub_kind-carrying variant has no literal `kind` enum: {variant}")
        });
        for k in kind_enum {
            out.insert(
                k.as_str()
                    .unwrap_or_else(|| panic!("`kind` enum value is not a string: {k}"))
                    .to_string(),
            );
        }
    }
    out
}

/// The kinds the page's "These kinds carry a `sub_kind`" sentence lists.
fn page_sub_kind_list(page: &str) -> Vec<String> {
    const MARKER: &str = "kinds carry a `sub_kind`: ";
    let start = page
        .find(MARKER)
        .unwrap_or_else(|| panic!("{PAGE_PATH}: the sub_kind sentence is missing"))
        + MARKER.len();
    let rest = &page[start..];
    let end = rest.find(". Where the").unwrap_or_else(|| {
        panic!("{PAGE_PATH}: the sub_kind sentence's closing clause is missing")
    });
    rest[..end]
        .replace('\n', " ")
        .split(',')
        .map(|s| s.trim().trim_matches('`').to_string())
        .collect()
}

#[test]
fn the_sub_kind_list_agrees_with_the_schema() {
    let page_list = page_sub_kind_list(PAGE);
    let page_set: BTreeSet<String> = page_list.iter().cloned().collect();
    assert_eq!(
        page_set.len(),
        page_list.len(),
        "{PAGE_PATH}'s sub_kind sentence names a kind twice: {page_list:?}"
    );
    let schema_set = kinds_carrying_sub_kind();
    assert_eq!(
        page_set,
        schema_set,
        "{PAGE_PATH}'s \"These kinds carry a `sub_kind`\" sentence disagrees with \
         docs/reference/schemas/doctor.json:\n  page only: {:?}\n  schema only: {:?}",
        page_set.difference(&schema_set).collect::<Vec<_>>(),
        schema_set.difference(&page_set).collect::<Vec<_>>()
    );
}

#[test]
fn the_sub_kind_list_check_reports_a_drifted_entry() {
    let dropped = PAGE.replacen("`alignment`, ", "", 1);
    assert_ne!(dropped, PAGE, "the seeded edit matched nothing");
    let page_set: BTreeSet<String> = page_sub_kind_list(&dropped).into_iter().collect();
    let schema_set = kinds_carrying_sub_kind();
    assert!(
        schema_set.difference(&page_set).any(|k| k == "alignment"),
        "dropping `alignment` from the sentence must leave it missing from the \
         parsed set"
    );
}

// ---------------------------------------------------------------------------
// Instrument 2: the finding types' own doc comments
// ---------------------------------------------------------------------------

/// Phrases that state a disposition, longest first so a negation is consumed
/// before the word it negates.
const CLAIMS: &[(&str, FixDisposition)] = &[
    ("not auto-fixable", FixDisposition::ReportOnly),
    ("never auto-fixed", FixDisposition::ReportOnly),
    ("no auto-fix", FixDisposition::ReportOnly),
    ("safe to auto-fix", FixDisposition::Auto),
    ("auto-fixable", FixDisposition::Auto),
    ("report-only", FixDisposition::ReportOnly),
];

/// Everything in the family the vocabulary above is carved out of. A block
/// matching this and none of [`CLAIMS`] is reported: an unread spelling is
/// how a one-spelling matcher passes a contradiction.
const FAMILY: &[&str] = &["auto-fix", "report-only", "report only"];

#[derive(Debug, PartialEq)]
enum Claim {
    None,
    Stated(FixDisposition),
    Unreadable(String),
}

/// Lower-cased, with markdown emphasis dropped and every run of whitespace
/// collapsed. A claim split across two `///` lines by a `**bold**` span is the
/// same claim, and the first version of this check missed one for that reason.
fn flatten(doc: &str) -> String {
    doc.to_lowercase()
        .replace(['*', '`'], "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn claim_of(doc: &str) -> Claim {
    let mut residue = flatten(doc);
    let mut stated: Option<FixDisposition> = None;
    let mut conflicting = false;
    for (phrase, disposition) in CLAIMS {
        if !residue.contains(phrase) {
            continue;
        }
        residue = residue.replace(phrase, " ");
        match stated {
            Some(previous) if previous != *disposition => conflicting = true,
            _ => stated = Some(*disposition),
        }
    }
    if conflicting {
        return Claim::Unreadable("states two dispositions at once".into());
    }
    if let Some(unread) = FAMILY.iter().find(|f| residue.contains(**f)) {
        return Claim::Unreadable(format!("`{unread}` in a phrasing the vocabulary misses"));
    }
    match stated {
        Some(d) => Claim::Stated(d),
        None => Claim::None,
    }
}

/// A variant of one of the finding enums: its name, its doc block, and the
/// sub-kind enum it delegates to when it has one.
struct Variant {
    name: String,
    line: usize,
    doc: String,
    delegates_to: Option<String>,
}

fn kebab(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_uppercase() {
            if i > 0 {
                out.push('-');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Variants of `enum <name>`, with the doc block that precedes each and the
/// sub-kind enum it names in a `sub_kind` or `kind` field.
///
/// Crude on purpose, and keyed to how `src/check.rs` is written: a variant
/// starts at four-space indent with an uppercase letter, and the enum ends at
/// the first line that is exactly `}`.
fn variants_of(source: &str, enum_name: &str) -> Vec<Variant> {
    let Some(offset) = source.find(&format!("pub enum {enum_name} {{")) else {
        return Vec::new();
    };
    let preceding = source[..offset].lines().count();
    let mut out = Vec::new();
    let mut doc: Vec<&str> = Vec::new();
    let mut pending: Option<Variant> = None;
    for (i, line) in source[offset..].lines().enumerate().skip(1) {
        if line == "}" {
            break;
        }
        if let Some(variant) = pending.as_mut() {
            if let Some(field) = line.trim().strip_prefix("sub_kind: ") {
                variant.delegates_to = Some(field.trim_end_matches(',').to_string());
            } else if let Some(field) = line.trim().strip_prefix("kind: ") {
                variant.delegates_to = Some(field.trim_end_matches(',').to_string());
            }
            if line == "    }," || line == "    }" {
                out.push(pending.take().expect("a variant is open"));
            }
            continue;
        }
        if let Some(text) = line
            .strip_prefix("    /// ")
            .or_else(|| (line == "    ///").then_some(""))
        {
            doc.push(text);
            continue;
        }
        let Some(rest) = line.strip_prefix("    ") else {
            continue;
        };
        if !rest.starts_with(|c: char| c.is_uppercase()) {
            doc.clear();
            continue;
        }
        let name: String = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if name.is_empty() {
            doc.clear();
            continue;
        }
        let variant = Variant {
            name,
            line: preceding + i + 1,
            doc: doc.join("\n"),
            delegates_to: None,
        };
        doc.clear();
        if rest.ends_with('{') {
            pending = Some(variant);
        } else {
            out.push(variant);
        }
    }
    out
}

/// Doc comments on the finding types that the register contradicts, or that
/// state a disposition where no single one applies.
fn doc_contradictions(source: &str, register: &BTreeMap<String, FixDisposition>) -> Vec<String> {
    let mut found = Vec::new();
    let mut read = 0usize;

    let top = variants_of(source, "CheckViolation");
    for variant in &top {
        read += 1;
        let claim = claim_of(&variant.doc);
        if let Some(sub_enum) = &variant.delegates_to {
            let subs = variants_of(source, sub_enum);
            let tokens: Vec<String> = subs
                .iter()
                .map(|sub| format!("{}/{}", kebab(&variant.name), kebab(&sub.name)))
                .collect();
            // A claim on the owner is a claim about the whole set, which is
            // the shape that went stale twice. Allowed only while the set
            // really is uniform — a sub-kind added with a different
            // disposition then lands here rather than under a wrong sentence.
            if let Claim::Stated(stated) = claim {
                let uniform =
                    !tokens.is_empty() && tokens.iter().all(|t| register.get(t) == Some(&stated));
                if !uniform {
                    found.push(format!(
                        "src/check.rs:{}: `CheckViolation::{}` says {}, and its sub-kinds do \
                         not all agree — state the disposition per sub-kind",
                        variant.line,
                        variant.name,
                        describe(stated)
                    ));
                }
            }
            if let Claim::Unreadable(why) = &claim {
                found.push(format!(
                    "src/check.rs:{}: `CheckViolation::{}` {why}",
                    variant.line, variant.name
                ));
            }
            for (sub, token) in subs.iter().zip(&tokens) {
                read += 1;
                found.extend(disagreement(
                    &format!("{sub_enum}::{}", sub.name),
                    sub.line,
                    token,
                    claim_of(&sub.doc),
                    register,
                ));
            }
            continue;
        }
        found.extend(disagreement(
            &format!("CheckViolation::{}", variant.name),
            variant.line,
            &kebab(&variant.name),
            claim,
            register,
        ));
    }

    if read < 50 {
        found.push(format!(
            "the source walk read only {read} variants of src/check.rs — it has stopped \
             finding the finding types, and every comparison above is vacuous"
        ));
    }
    found
}

fn disagreement(
    site: &str,
    line: usize,
    token: &str,
    claim: Claim,
    register: &BTreeMap<String, FixDisposition>,
) -> Vec<String> {
    let prefix = format!("{token}/");
    let kinds: Vec<&FixDisposition> = register
        .iter()
        .filter(|(key, _)| key.starts_with(&prefix))
        .map(|(_, disposition)| disposition)
        .collect();
    if register.get(token).is_none() && !kinds.is_empty() {
        return match claim {
            Claim::Stated(stated) if kinds.iter().any(|kind| **kind != stated) => vec![format!(
                "src/check.rs:{line}: `{site}` says {}, and its sub-kinds do not all agree",
                describe(stated)
            )],
            Claim::Unreadable(why) => vec![format!("src/check.rs:{line}: `{site}` {why}")],
            _ => Vec::new(),
        };
    }
    let Some(expected) = register.get(token) else {
        return vec![format!(
            "src/check.rs:{line}: `{site}` maps to token `{token}`, which the register does \
             not carry — the naming convention the walk assumes has broken"
        )];
    };
    match claim {
        Claim::None => Vec::new(),
        Claim::Unreadable(why) => vec![format!(
            "src/check.rs:{line}: `{site}` {why}, so nothing can check it against the register"
        )],
        Claim::Stated(stated) => {
            let agrees = matches!(
                (stated, expected),
                (FixDisposition::Auto, FixDisposition::Auto)
                    | (FixDisposition::ReportOnly, FixDisposition::ReportOnly)
            );
            if agrees {
                Vec::new()
            } else {
                vec![format!(
                    "src/check.rs:{line}: `{site}` says {}, the register says {}",
                    describe(stated),
                    describe(*expected)
                )]
            }
        }
    }
}

#[test]
fn no_finding_doc_comment_contradicts_the_register() {
    let found = doc_contradictions(CHECK_RS, &register());
    assert!(
        found.is_empty(),
        "doc comments on the finding types disagree with \
         `CheckViolation::fix_disposition`:\n  {}",
        found.join("\n  ")
    );
}

/// The vacuity this instrument is one broken `flatten` away from: a
/// classifier that reads every block as making no claim reports nothing and
/// is indistinguishable, when green, from a tree with no contradictions.
#[test]
fn the_doc_walk_actually_recognizes_the_claims_in_the_source() {
    let top = variants_of(CHECK_RS, "CheckViolation");
    assert!(
        top.len() >= 30,
        "the variant parser recovered only {} `CheckViolation` variants",
        top.len()
    );
    let owners = top.iter().filter(|v| v.delegates_to.is_some()).count();
    assert!(
        owners >= 8,
        "only {owners} variants were read as owning a sub-kind enum, so most of the \
         sub-kind docs are never visited"
    );
    let stated = top
        .iter()
        .filter(|v| matches!(claim_of(&v.doc), Claim::Stated(_)))
        .count();
    assert!(
        stated >= 10,
        "the classifier recognized a disposition in only {stated} of the {} \
         `CheckViolation` docs — it has stopped reading claims, and every comparison \
         above passes for that reason",
        top.len()
    );
    // The two spellings that broke the first version of the classifier: one
    // split across `///` lines by a bold span, one that says "safe to
    // auto-fix" rather than "auto-fixable".
    assert_eq!(
        claim_of("age and the path. **Never\nauto-fixed**: another terminal may be"),
        Claim::Stated(FixDisposition::ReportOnly)
    );
    assert_eq!(
        claim_of("Safe to auto-fix with `git reset`"),
        Claim::Stated(FixDisposition::Auto)
    );
    assert_eq!(claim_of("`--fix` retracts it"), Claim::None);
}

#[test]
fn the_doc_check_reports_a_comment_that_drifted_from_the_register() {
    let register = register();

    let flipped = CHECK_RS.replace(
        "    /// A directory under `projects/` that holds an `rwv.toml` but whose path",
        "    /// Auto-fixable. A directory under `projects/` that holds an `rwv.toml` but whose path",
    );
    assert_ne!(flipped, CHECK_RS, "the seeded edit matched nothing");
    let found = doc_contradictions(&flipped, &register);
    assert!(
        found
            .iter()
            .any(|f| f.contains("UnnameableProject") && f.contains("Auto-fixable")),
        "a doc claiming a repair the register withholds must be reported; got:\n  {}",
        found.join("\n  ")
    );

    let on_parent = CHECK_RS.replace(
        "    /// A `.rwv-workweave` marker tree anomaly:",
        "    /// Auto-fixable. A `.rwv-workweave` marker tree anomaly:",
    );
    assert_ne!(on_parent, CHECK_RS, "the seeded edit matched nothing");
    let found = doc_contradictions(&on_parent, &register);
    assert!(
        found
            .iter()
            .any(|f| f.contains("CheckViolation::WorkweaveTreeIntegrity")),
        "the shape that went stale twice — one claim covering a set of sub-kinds — must be \
         reported; got:\n  {}",
        found.join("\n  ")
    );

    let unread = CHECK_RS.replace(
        "    /// A directory under a registry path not listed",
        "    /// Beyond auto-fixing. A directory under a registry path not listed",
    );
    assert_ne!(unread, CHECK_RS, "the seeded edit matched nothing");
    let found = doc_contradictions(&unread, &register);
    assert!(
        found
            .iter()
            .any(|f| f.contains("CheckViolation::OrphanedClone") && f.contains("vocabulary")),
        "a disposition phrased outside the vocabulary must be reported, not skipped; got:\n  {}",
        found.join("\n  ")
    );

    let blinded = doc_contradictions("pub enum CheckViolation {\n}\n", &register);
    assert!(
        blinded.iter().any(|f| f.contains("vacuous")),
        "a walk that reads nothing must say so; got:\n  {}",
        blinded.join("\n  ")
    );
}

// ---------------------------------------------------------------------------
// Instrument 3: the operator surfaces point at the page instead of copying it
// ---------------------------------------------------------------------------

#[test]
fn the_fix_flag_help_points_at_the_page_and_names_no_arms() {
    let help = String::from_utf8(
        common::rwv()
            .args(["doctor", "--help"])
            .output()
            .expect("`rwv doctor --help` runs")
            .stdout,
    )
    .expect("help output is UTF-8");

    assert!(
        help.contains("rwv explain <kind>"),
        "`--fix` help must send the operator to the one enumeration; got:\n{help}"
    );
    for (token, disposition) in register() {
        if matches!(disposition, FixDisposition::Auto) {
            assert!(
                !help.contains(&token),
                "`rwv doctor --help` names the finding `{token}` — the flag help is \
                 enumerating the set again"
            );
        }
    }
    for flag in register().values().filter_map(|d| match d {
        FixDisposition::Consented(flag) => Some(*flag),
        _ => None,
    }) {
        assert!(
            help.contains(flag),
            "the register names `{flag}` as a consent flag and `rwv doctor --help` does not \
             carry it"
        );
    }
}

#[test]
fn the_explain_page_points_at_the_findings_page() {
    let template = include_str!("../../docs/reference/explain/templates/doctor.md.tmpl");
    assert!(
        template.contains("docs/reference/doctor-findings.md"),
        "`rwv explain doctor` must send the operator to the one enumeration"
    );
    let cli_md = include_str!("../../docs/reference/cli.md");
    assert!(
        cli_md.contains("doctor-findings.md"),
        "the `--fix` row of docs/reference/cli.md must send the operator to the one \
         enumeration"
    );
}

// ---------------------------------------------------------------------------
// Instrument 4: every repair announcement against the register
// ---------------------------------------------------------------------------
//
// The register instruments above compare what is SAID about the set — the
// page, the doc comments — against the register. This one compares what is
// DONE: every `[fixed]` announcement in `src/check.rs` must be bound to a
// finding the register marks Auto or Consented, or declared a no-variant
// boundary. The two pre-collection passes (`apply_prelude_repairs`,
// `apply_workspace_repairs`) repair workspace state before findings are
// collected and name no `CheckViolation`, so the runtime disposition gate in
// `apply_finding_repairs` never sees them — a repair arm added there for a
// report-only finding would be dead code with no witness. The announcement is
// the observable every arm carries, and this walk is what turns that dead arm
// into a red test.
//
// The binding table is hand-maintained, and the walk is what forces it
// complete: an announcement with no binding is reported (so a new arm cannot
// land unmapped), a binding whose needle matches nothing is reported (so an
// entry cannot outlive its arm), and a bound token the register calls
// report-only is reported (the self-contradiction this instrument exists
// for). A binding may cover several announcements (one migration message
// family) and several tokens (one pass repairing a set of findings).

/// What one repair announcement is bound to.
enum Binding {
    /// The register tokens for the finding(s) this arm repairs or pre-empts.
    /// Every token must exist in the register and be Auto or Consented.
    Findings(&'static [&'static str]),
    /// The repair acts on state with no `CheckViolation` variant, so the
    /// register cannot govern it. The reason is stated so the boundary is a
    /// checked artifact rather than an unread comment.
    NoVariant(&'static str),
}

/// Needle → binding. The needle must appear on the same source line as the
/// `[fixed]` literal it binds (format strings put the discriminating text
/// there), and must match exactly one table entry per announcement.
fn repair_bindings() -> Vec<(&'static str, Binding)> {
    use Binding::{Findings, NoVariant};
    vec![
        // --- repair_member_gaps ----------------------------------------
        (
            "created the checkout of",
            Findings(&["workweave-drift/missing", "workweave-drift/symlink"]),
        ),
        (
            "relinked the checkout of",
            Findings(&[
                "workweave-drift/dangling-link",
                "workweave-drift/dangling-link-unfetched",
            ]),
        ),
        // --- repair_standalone_members ---------------------------------
        (
            "replaced the full clone of",
            Findings(&["clone-topology/standalone-in-workweave"]),
        ),
        // --- repair_uninitialized_submodules ----------------------------
        (
            "checked out submodule",
            Findings(&["uninitialized-submodule/fetched"]),
        ),
        // --- repair_member_permissions ---------------------------------
        (
            "settled {changed} tracked file(s)",
            Findings(&[
                "member-permissions/writable-reference",
                "member-permissions/read-only-member",
            ]),
        ),
        // --- apply_finding_repairs -------------------------------------
        (
            "a copy of workweave",
            Findings(&["workweave-tree-integrity/duplicate-name"]),
        ),
        (
            "finished deleting workweave",
            Findings(&["workweave-tree-integrity/unfinished-delete"]),
        ),
        (
            "projectless-dir: removed the empty directory",
            Findings(&["projectless-dir"]),
        ),
        ("abandoned-trash: deleted", Findings(&["abandoned-trash"])),
        (
            "unrecognized-starting-state-ref for",
            Findings(&["unrecognized-starting-state-ref"]),
        ),
        (
            "unanchored-restore-point for",
            Findings(&["unanchored-restore-point"]),
        ),
        // --- apply_workspace_repairs -----------------------------------
        (
            "cleared `.rwv-active`",
            Findings(&["dangling-active-project"]),
        ),
        (
            "it named no project rwv can select",
            Findings(&["unreadable-active-project"]),
        ),
        (
            "deleted `.rwv-active` at",
            Findings(&["weave-root-identity-conflict/registered-workweave"]),
        ),
        (
            "set up the lock merge driver's attribute line in",
            Findings(&[
                "missing-lock-merge-driver/attribute-absent",
                "missing-lock-merge-driver/attribute-legacy",
            ]),
        ),
        (
            "wrote the lock merge driver's attribute line in",
            Findings(&[
                "missing-lock-merge-driver/attribute-absent",
                "missing-lock-merge-driver/attribute-legacy",
            ]),
        ),
        (
            "defined the lock merge driver in",
            Findings(&[
                "missing-lock-merge-driver/config-absent",
                "missing-lock-merge-driver/config-legacy",
            ]),
        ),
        // --- apply_finding_repairs -------------------------------------
        (
            "rwv.toml does not take",
            Findings(&["unparseable-project/unknown-key"]),
        ),
        (
            "rewrote what an earlier release wrote in rwv.toml",
            Findings(&["unparseable-project/pre-schema"]),
        ),
        (
            "re-pointed dangling parent",
            Findings(&["workweave-tree-integrity/dangling-parent"]),
        ),
        (
            "the weave root moved: re-pointed",
            Findings(&["workweave-tree-integrity/stale-registry-entry"]),
        ),
        (
            "the weave root moved from",
            Findings(&["workweave-tree-integrity/stale-registry-entry"]),
        ),
        (
            "pruned stale registry entry",
            Findings(&["workweave-tree-integrity/stale-registry-entry"]),
        ),
        (
            "restored the marker of workweave",
            Findings(&["workweave-tree-integrity/stale-registry-entry"]),
        ),
        (
            "unreadable-workweave-index of project",
            Findings(&["unreadable-workweave-index/rebuildable"]),
        ),
        (
            "adopted workweave",
            Findings(&["workweave-tree-integrity/unregistered-workweave"]),
        ),
        (
            "recorded the workweave this run stands in",
            Findings(&[
                "workweave-tree-integrity/unregistered-workweave",
                "workweave-tree-integrity/stale-registry-entry",
            ]),
        ),
        (
            "drift in",
            Findings(&["record-drift/safe-to-fix", "working-tree-drift/safe-to-fix"]),
        ),
        (
            "interrupted write in",
            Findings(&["record-drift/safe-to-fix", "working-tree-drift/safe-to-fix"]),
        ),
        (
            "stale-checkout-registration for",
            Findings(&["stale-checkout-registration/directory-gone"]),
        ),
        (
            "orphaned-starting-state for",
            Findings(&["orphaned-starting-state/redundant"]),
        ),
        ("orphaned-record for", Findings(&["orphaned-record"])),
        (
            "ended-outside-record for",
            Findings(&["ended-outside-record"]),
        ),
        (
            "claim-owner-unreachable at",
            Findings(&["claim-owner-unreachable"]),
        ),
        // --- forget_gone_workspace ---------------------------------------
        ("forgot the checkout", Findings(&["unreadable-holder"])),
        (
            "released what the gone workspace held",
            Findings(&["unreadable-holder"]),
        ),
        ("claim-unreadable at", Findings(&["claim-unreadable"])),
        (
            "claim-holder-unreachable at",
            Findings(&["claim-holder-unreachable"]),
        ),
        (
            "checkout-busy other-host at",
            Findings(&["checkout-busy/other-host"]),
        ),
        (
            "checkout-unrecorded-clean at",
            Findings(&["checkout-unrecorded-clean"]),
        ),
        (
            "checkout-interrupted keyless at",
            Findings(&["checkout-interrupted/keyless"]),
        ),
        (
            "dead-op-lease for",
            Findings(&[
                "dead-op-lease/owner-record-absent",
                "dead-op-lease/owner-op-id-mismatch",
            ]),
        ),
        // --- finish_checkout_write ---------------------------------------
        (
            "interrupted-checkout-write {token} at {}: finished it",
            Findings(&[
                "interrupted-checkout-write/create",
                "interrupted-checkout-write/remove",
            ]),
        ),
        (
            "interrupted-checkout-write {token} at {}: it had written",
            Findings(&[
                "interrupted-checkout-write/create",
                "interrupted-checkout-write/remove",
            ]),
        ),
        // --- collect_doctor_issues (integration pass) ------------------
        (
            "regenerated integration content",
            NoVariant(
                "integration-content drift is an integration Issue, not a CheckViolation; \
                 it carries no disposition for the register to state",
            ),
        ),
        (
            "recorded that its files stand on its",
            NoVariant(
                "an unrecorded checkout differing from its tip is an unjudged Issue, not a \
                 CheckViolation; `--take-files-as-edits` is its consent, so it carries no \
                 disposition for the register to state",
            ),
        ),
        (
            "re-surfaced symlinks",
            NoVariant(
                "surfacing symlinks are an integration Issue, not a CheckViolation; \
                 they carry no disposition for the register to state",
            ),
        ),
    ]
}

/// One `[fixed]` announcement in production code: the enclosing top-level
/// function, the 1-based line, and the line text.
struct Announcement {
    function: String,
    line: usize,
    text: String,
}

/// Every `[fixed]` announcement in `source`, comment lines dropped.
fn fixed_announcements(source: &str) -> Vec<Announcement> {
    let mut out = Vec::new();
    let mut function = String::from("<module scope>");
    for (i, line) in source.lines().enumerate() {
        if !line.starts_with(char::is_whitespace) {
            let rest = line
                .strip_prefix("pub(crate) ")
                .or_else(|| line.strip_prefix("pub "))
                .unwrap_or(line);
            if let Some(rest) = rest.strip_prefix("fn ") {
                if let Some(name) = rest.split(['(', '<', ' ']).next() {
                    function = name.to_string();
                }
            }
        }
        if line.trim_start().starts_with("//") {
            continue;
        }
        if line.contains("[fixed]") {
            out.push(Announcement {
                function: function.clone(),
                line: i + 1,
                text: line.to_string(),
            });
        }
    }
    out
}

/// Every way the announcements and the bindings disagree with each other or
/// with the register; empty means the invariant holds.
fn repair_arm_gaps(
    source: &str,
    bindings: &[(&'static str, Binding)],
    register: &BTreeMap<String, FixDisposition>,
) -> Vec<String> {
    let announcements = fixed_announcements(source);
    let mut gaps = Vec::new();
    let mut used: BTreeSet<usize> = BTreeSet::new();

    if announcements.len() < 18 {
        gaps.push(format!(
            "the walk found only {} `[fixed]` announcements in src/check.rs — it has \
             stopped seeing the repair arms, and every binding below it holds vacuously",
            announcements.len()
        ));
    }

    for a in &announcements {
        let matched: Vec<usize> = bindings
            .iter()
            .enumerate()
            .filter(|(_, (needle, _))| a.text.contains(needle))
            .map(|(i, _)| i)
            .collect();
        match matched.as_slice() {
            [] => gaps.push(format!(
                "src/check.rs:{}: a repair announced in `{}` is bound to nothing — add \
                 it to the binding table with the finding it repairs (which the register \
                 must mark Auto or Consented), or it is a repair the register never \
                 authorized",
                a.line, a.function
            )),
            [one] => {
                used.insert(*one);
                match &bindings[*one].1 {
                    Binding::NoVariant(_) => {}
                    Binding::Findings(tokens) => {
                        for token in *tokens {
                            match register.get(*token) {
                                None => gaps.push(format!(
                                    "src/check.rs:{}: bound to `{token}`, which the register \
                                     does not carry — the token has a typo or the finding \
                                     is gone",
                                    a.line
                                )),
                                Some(FixDisposition::ReportOnly) => gaps.push(format!(
                                    "src/check.rs:{}: `{}` repairs `{token}`, and the \
                                     register says {} — the arm and the declaration \
                                     contradict each other; align the register or remove \
                                     the arm",
                                    a.line,
                                    a.function,
                                    describe(FixDisposition::ReportOnly)
                                )),
                                Some(_) => {}
                            }
                        }
                    }
                }
            }
            many => gaps.push(format!(
                "src/check.rs:{}: {} binding needles match one announcement — the walk \
                 cannot tell which binding governs it: {:?}",
                a.line,
                many.len(),
                many.iter().map(|i| bindings[*i].0).collect::<Vec<_>>()
            )),
        }
    }

    for (i, (needle, _)) in bindings.iter().enumerate() {
        if !used.contains(&i) {
            gaps.push(format!(
                "binding `{needle}` matched no announcement — the arm it bound has gone; \
                 remove the entry"
            ));
        }
    }

    gaps
}

#[test]
fn every_repair_announcement_is_bound_to_a_repairable_finding() {
    let gaps = repair_arm_gaps(CHECK_RS, &repair_bindings(), &register());
    assert!(
        gaps.is_empty(),
        "the repair arms in src/check.rs and `CheckViolation::fix_disposition` \
         disagree:\n  {}",
        gaps.join("\n  ")
    );
}

/// The vacuity this instrument is one broken scanner away from: a walk that
/// sees no announcements binds nothing and reports nothing.
#[test]
fn the_repair_walk_actually_reads_the_arms() {
    let announcements = fixed_announcements(CHECK_RS);
    let per_fn = |name: &str| announcements.iter().filter(|a| a.function == name).count();
    assert!(
        per_fn("apply_workspace_repairs") >= 1,
        "the walk sees no repair announcement in `apply_workspace_repairs` — the \
         pre-collection pass this instrument exists for has gone dark to it; an arm it \
         misses is a binding that matches no announcement, which \
         `every_repair_announcement_is_bound_to_a_repairable_finding` reports"
    );
    assert!(
        per_fn("apply_finding_repairs") >= 6,
        "the walk sees only {} repair announcements in `apply_finding_repairs`",
        per_fn("apply_finding_repairs")
    );
    // The doc-comment mentions of `[fixed]` in src/check.rs must not be read
    // as announcements — a walk that counts prose overstates its coverage.
    assert!(
        announcements.iter().all(|a| a.text.contains('"')),
        "an announcement without a string literal on its line is a comment the \
         filter missed"
    );
    // At least one bound token is consent-gated, so the walk demonstrably
    // accepts Consented alongside Auto rather than only ever seeing Auto.
    let register = register();
    let consented_bound = repair_bindings().iter().any(|(_, b)| match b {
        Binding::Findings(tokens) => tokens
            .iter()
            .any(|t| matches!(register.get(*t), Some(FixDisposition::Consented(_)))),
        Binding::NoVariant(_) => false,
    });
    assert!(
        consented_bound,
        "no binding covers a consented finding — the Consented arm of the check is \
         never exercised"
    );
    // A no-variant boundary is a claim of absence — that no `CheckViolation`
    // exists for the state the arm repairs. The claim must be stated, and
    // must name the type it claims absent, or the boundary is an entry
    // someone can extend without saying what they are exempting.
    for (needle, binding) in repair_bindings() {
        if let Binding::NoVariant(reason) = binding {
            assert!(
                reason.contains("CheckViolation"),
                "the no-variant boundary for `{needle}` does not state what it \
                 exempts the arm from; got: {reason:?}"
            );
        }
    }
}

#[test]
fn the_repair_walk_reports_a_dead_arm_and_a_report_only_binding() {
    let register = register();
    let bindings = repair_bindings();

    // A repair arm added in the pre-collection pass with no binding: the
    // shape this instrument exists for. Seeded by injecting an announcement
    // into `apply_workspace_repairs`' source text.
    let anchor = "    for project in driver_projects {\n        let project_repo = project_dir(&world.workspace_dir, &project.name);";
    let seeded = CHECK_RS.replacen(
        anchor,
        "    println!(\"[fixed] core: refreshed the stale lock\");\n\
         \x20   for project in driver_projects {\n        let project_repo = project_dir(&world.workspace_dir, &project.name);",
        1,
    );
    assert_ne!(seeded, CHECK_RS, "the seeded edit matched nothing");
    let gaps = repair_arm_gaps(&seeded, &bindings, &register);
    assert!(
        gaps.iter()
            .any(|g| g.contains("apply_workspace_repairs") && g.contains("bound to nothing")),
        "an unbound repair announcement in a pre-collection pass must be reported; \
         got:\n  {}",
        gaps.join("\n  ")
    );

    // The same arm bound to a finding the register calls report-only: the
    // contributor mapped their dead arm, and the register contradicts them.
    let mut contradicted = repair_bindings();
    contradicted.push((
        "refreshed the stale lock",
        Binding::Findings(&["ignored-manifest-key"]),
    ));
    let gaps = repair_arm_gaps(&seeded, &contradicted, &register);
    assert!(
        gaps.iter()
            .any(|g| g.contains("ignored-manifest-key") && g.contains("Report-only")),
        "a repair arm bound to a report-only finding must be reported; got:\n  {}",
        gaps.join("\n  ")
    );

    // A binding token the register does not carry.
    let mut typoed = repair_bindings();
    typoed.push((
        "refreshed the stale lock",
        Binding::Findings(&["ignored-manifest-ke"]),
    ));
    let gaps = repair_arm_gaps(&seeded, &typoed, &register);
    assert!(
        gaps.iter()
            .any(|g| g.contains("ignored-manifest-ke") && g.contains("does not carry")),
        "a bound token missing from the register must be reported; got:\n  {}",
        gaps.join("\n  ")
    );

    // A binding whose arm is gone.
    let mut stale = repair_bindings();
    stale.push((
        "a message no arm prints",
        Binding::Findings(&["ignored-manifest-key"]),
    ));
    let gaps = repair_arm_gaps(CHECK_RS, &stale, &register);
    assert!(
        gaps.iter()
            .any(|g| g.contains("a message no arm prints") && g.contains("matched no announcement")),
        "a binding that outlived its arm must be reported; got:\n  {}",
        gaps.join("\n  ")
    );

    // A source the scanner cannot see into must say so rather than pass.
    let gaps = repair_arm_gaps("fn apply_finding_repairs() {}\n", &bindings, &register);
    assert!(
        gaps.iter().any(|g| g.contains("vacuously")),
        "a walk that reads nothing must say so; got:\n  {}",
        gaps.join("\n  ")
    );
}
