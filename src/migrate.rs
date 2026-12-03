//! The one owner of state an earlier release wrote: the arms `rwv doctor
//! --migrate` runs, the retired names that mark state older than any arm
//! still migrates, and the floor between them.
//!
//! A reader that meets state it cannot use hands its own data to
//! [`recognize`] and refuses with what comes back. Nothing outside this
//! module names an arm or branches on a release number.

use crate::path_spelling::WirePath;
use crate::refusal::RefusalKind;
use schemars::JsonSchema;
use serde::Serialize;
use std::path::{Path, PathBuf};

mod index_path;
mod locate;
mod marker_name;
mod pre_flat;
pub mod removed_spellings;

/// The oldest release whose state an arm migrates.
const MIGRATES_FROM: Release = Release(0, 25, 0);

/// The newest release that still carries the arms the floor passed: the last
/// one cut before the floor rose.
const BRIDGE: Release = Release(0, 27, 2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Release(u16, u16, u16);

impl std::fmt::Display for Release {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// Each arm of `rwv doctor --migrate`. Its token is the `unmigrated`
/// sub-kind it reports under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Arm {
    MarkerName,
    IndexPath,
}

/// What an arm's page entry says.
struct ArmEntry {
    state: &'static str,
    why: &'static str,
    effect: &'static str,
    refused_by: &'static str,
}

impl Arm {
    const ALL: [Arm; 2] = [Arm::MarkerName, Arm::IndexPath];

    fn token(self) -> String {
        crate::wire_token::wire_token(&self)
    }

    fn wrote(self) -> (Release, Release) {
        match self {
            Arm::MarkerName => (Release(0, 17, 0), Release(0, 25, 0)),
            Arm::IndexPath => (Release(0, 13, 0), Release(0, 25, 0)),
        }
    }

    fn after(self) -> &'static [Arm] {
        match self {
            Arm::MarkerName => &[],
            Arm::IndexPath => &[Arm::MarkerName],
        }
    }

    fn entry(self) -> &'static ArmEntry {
        match self {
            Arm::MarkerName => &ArmEntry {
                state: "A `.rwv-workweave` marker written as JSON with `primary`, `project` and \
                        `parent` and no `name`.",
                why: "The marker carries the workweave's own name, so a lost index is rebuilt \
                      whole wherever the directory is. A release that wrote no name kept it \
                      only in the project's workweave index.",
                effect: "Writes the whole current marker. The name is the one the project's \
                         index records for that directory, read at the old path while the file \
                         there stands, else at the path this release keeps the index. A marker \
                         neither records a name for is not migrated: `rwv doctor` reports it \
                         as an unreadable marker, with the \
                         `rwv workweave create <name> --project <project> --dir <dir>` line \
                         that names the workweave and keeps what it holds.",
                refused_by: "every verb that resolves the workweave root, `rwv doctor` \
                             included",
            },
            Arm::IndexPath => &ArmEntry {
                state: "A project's workweave index at `projects/<project>/.rwv-workweave-index`, \
                        inside the project checkout.",
                why: "A workweave index is kept with the project clone, in the directory its worktrees \
                      share, so every workweave reaches it from its own checkout and `git \
                      clean` in the primary's checkout cannot reach it.",
                effect: "Writes the index into the clone's shared directory, listing each \
                         workweave a checkout of the clone sits in with the parent its marker \
                         records, and taking the old file's `container` as the basedir. Then \
                         removes the old file. An index already there is kept. It waits for \
                         `marker-name`, which reads the names the old file records.",
                refused_by: "every verb that reads the workweave index",
            },
        }
    }
}

/// How a retired name is found in the state of a subject.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LedgerSubject {
    ManifestTable,
    LockField,
    WeaveBranch,
}

impl LedgerSubject {
    fn phrase(self) -> &'static str {
        match self {
            LedgerSubject::ManifestTable => "a table of `rwv.toml`",
            LedgerSubject::LockField => "a field of `rwv.lock`",
            LedgerSubject::WeaveBranch => "a workweave branch shaped",
        }
    }
}

/// Where a retired name leads once no arm migrates it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route {
    #[expect(dead_code, reason = "rows an arm migrates are the other live arms'")]
    Arm(Arm),
    Bridge {
        release: Release,
        line: &'static str,
    },
    /// No release wrote the name where a bridge could read it: it reads as
    /// damage and takes its reader's own route.
    NoBridge,
}

/// A name an earlier release wrote in a namespace rwv owns. Rows are never
/// removed: a name retired is never written again, and a reader calls an
/// unknown name a newer rwv's only where no row holds it.
#[derive(Debug, Clone, Copy)]
pub struct Row {
    subject: LedgerSubject,
    name: &'static str,
    wrote: (Release, Release),
    route: Route,
}

const LEDGER: &[Row] = &[
    Row {
        subject: LedgerSubject::ManifestTable,
        name: "lock",
        wrote: (Release(0, 17, 0), Release(0, 23, 0)),
        route: Route::Bridge {
            release: BRIDGE,
            line: "rwv -C <checkout> doctor --fix",
        },
    },
    Row {
        subject: LedgerSubject::LockField,
        name: "workweave",
        wrote: (Release(0, 1, 0), Release(0, 16, 0)),
        route: Route::NoBridge,
    },
    Row {
        subject: LedgerSubject::WeaveBranch,
        name: "<project>--<name>/<segment>",
        wrote: (Release(0, 1, 0), Release(0, 15, 0)),
        route: Route::Bridge {
            release: Release(0, 25, 0),
            line: "rwv doctor --fix --all",
        },
    },
];

/// What a reader learns from [`recognize`].
#[derive(Debug, Clone, Copy)]
pub enum Earlier {
    Arm(Arm),
    BelowFloor(&'static Row),
}

impl Earlier {
    fn token(self) -> String {
        match self {
            Earlier::Arm(arm) => arm.token(),
            Earlier::BelowFloor(_) => BELOW_FLOOR.to_owned(),
        }
    }

    /// The refusal of a reader that met this state at `at`, naming the line
    /// that ends it where the operator stands.
    pub fn refusal(self, at: &Path) -> anyhow::Error {
        match self {
            Earlier::Arm(arm) => {
                let (first, last) = arm.wrote();
                crate::refusal::refusal(
                    RefusalKind::Unmigrated,
                    format!(
                        "{}: unmigrated {} ({}, which rwv {first}–{last} wrote). \
                         `rwv doctor --migrate` migrates it, from here or from anywhere in \
                         the weave:\n  rwv doctor --migrate",
                        at.display(),
                        arm.token(),
                        arm.entry().state.trim_end_matches('.'),
                    ),
                )
            }
            Earlier::BelowFloor(row) => floor_refusal(&[(row, at.to_path_buf())]),
        }
    }
}

const BELOW_FLOOR: &str = "below-floor";

impl Serialize for Earlier {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.token())
    }
}

impl JsonSchema for Earlier {
    fn schema_name() -> String {
        "UnmigratedSubKind".to_owned()
    }

    fn json_schema(_: &mut schemars::gen::SchemaGenerator) -> schemars::schema::Schema {
        schemars::schema::SchemaObject {
            instance_type: Some(schemars::schema::InstanceType::String.into()),
            enum_values: Some(
                Arm::ALL
                    .iter()
                    .map(|arm| arm.token())
                    .chain(std::iter::once(BELOW_FLOOR.to_owned()))
                    .map(serde_json::Value::String)
                    .collect(),
            ),
            ..Default::default()
        }
        .into()
    }
}

/// Where a site stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case", tag = "state")]
pub enum Standing {
    ToDo,
    Withheld { why: String, line: String },
    Choice { line: String },
}

/// One place the scan found state an earlier release wrote, and where it
/// stands. It is the `unmigrated` finding's payload.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Unmigrated {
    pub sub_kind: Earlier,
    pub place: WirePath,
    pub standing: Standing,
}

impl Unmigrated {
    fn at(earlier: Earlier, place: &Path, standing: Standing) -> Self {
        Unmigrated {
            sub_kind: earlier,
            place: WirePath::of(place),
            standing,
        }
    }

    pub fn description(&self) -> String {
        let what = match self.sub_kind {
            Earlier::Arm(arm) => arm.entry().state.trim_end_matches('.').to_owned(),
            Earlier::BelowFloor(row) => floor_state(row),
        };
        let then = match (&self.standing, self.sub_kind) {
            (_, Earlier::BelowFloor(row)) => format!(
                "this release migrates nothing that old; {}",
                bridge_sentence(row)
            ),
            (Standing::Choice { line }, _) => {
                format!("only the operator can name it:\n  {line}")
            }
            _ => "`rwv doctor --migrate` migrates it:\n  rwv doctor --migrate".to_owned(),
        };
        format!(
            "{}: unmigrated {}: {what}. {then}",
            self.place.as_str(),
            self.sub_kind.token()
        )
    }
}

/// What a reader hands to [`recognize`]: its own data.
pub enum Subject<'a> {
    Marker { text: &'a str, dir: &'a Path },
    Manifest(&'a str),
    Lock(&'a str),
    WeaveBranch { flat: &'a str, observed: &'a str },
    IndexFile(&'a crate::state_file::StatePath),
}

/// Whether `subject` is state an earlier release wrote, and which.
pub fn recognize(subject: Subject) -> Option<Earlier> {
    recognize_in(LEDGER, subject)
}

fn recognize_in(ledger: &'static [Row], subject: Subject) -> Option<Earlier> {
    match subject {
        Subject::Marker { text, dir } => {
            marker_name::recognizes(text, dir).then_some(Earlier::Arm(Arm::MarkerName))
        }
        Subject::IndexFile(path) => {
            (path.file() == crate::state_file::StateFile::OldPathWorkweaveIndex && path.exists())
                .then_some(Earlier::Arm(Arm::IndexPath))
        }
        Subject::Manifest(text) => {
            let table: toml::Table = text.parse().ok()?;
            ledger
                .iter()
                .find(|row| {
                    row.subject == LedgerSubject::ManifestTable && table.contains_key(row.name)
                })
                .map(Earlier::BelowFloor)
        }
        Subject::Lock(text) => {
            let serde_json::Value::Object(held) = serde_json::from_str(text).ok()? else {
                return None;
            };
            ledger
                .iter()
                .find(|row| row.subject == LedgerSubject::LockField && held.contains_key(row.name))
                .map(Earlier::BelowFloor)
        }
        Subject::WeaveBranch { flat, observed } => ledger
            .iter()
            .find(|row| {
                row.subject == LedgerSubject::WeaveBranch
                    && observed
                        .strip_prefix(flat)
                        .is_some_and(|rest| rest.starts_with('/'))
            })
            .map(Earlier::BelowFloor),
    }
}

/// `rwv.toml` at a commit other than a checkout's working state, read
/// through the transforms of the arms that migrate it.
pub fn historical(manifest_text: &str) -> std::borrow::Cow<'_, str> {
    std::borrow::Cow::Borrowed(manifest_text)
}

/// The place of one branch the pre-flat scan found: the store holding it,
/// the branch, and the project the workweave belongs to.
fn branch_place(store: &Path, project: &str, branch: &str) -> PathBuf {
    PathBuf::from(format!(
        "{} (branch `{branch}` of project `{project}`)",
        store.display()
    ))
}

/// The refusal of a create that meets branches of the pre-flat shape under
/// `flat` in `store`, naming each; `None` where none is.
pub(crate) fn pre_flat_refusal(
    store: &Path,
    flat: &str,
    branches: &[&str],
) -> Option<anyhow::Error> {
    let sites: Vec<(&'static Row, PathBuf)> = branches
        .iter()
        .filter_map(|observed| {
            let project =
                crate::naming::split_at_weave_separator(flat).map_or(flat, |(project, _)| project);
            match recognize(Subject::WeaveBranch { flat, observed }) {
                Some(Earlier::BelowFloor(row)) => {
                    Some((row, branch_place(store, project, observed)))
                }
                _ => None,
            }
        })
        .collect();
    (!sites.is_empty()).then(|| floor_refusal(&sites))
}

fn floor_state(row: &Row) -> String {
    format!(
        "{} `{}`, which rwv {}–{} wrote",
        row.subject.phrase(),
        row.name,
        row.wrote.0,
        row.wrote.1
    )
}

fn bridge_sentence(row: &Row) -> String {
    match row.route {
        Route::Bridge { release, line } => {
            format!("migrate it with rwv {release}: `{line}`")
        }
        Route::Arm(arm) => format!("`rwv doctor --migrate` migrates it ({})", arm.token()),
        Route::NoBridge => "no release migrates it".to_owned(),
    }
}

fn floor_refusal(sites: &[(&'static Row, PathBuf)]) -> anyhow::Error {
    let mut text = String::new();
    for (row, place) in sites {
        text.push_str(&format!(
            "rwv doctor --migrate: {}: unmigrated {BELOW_FLOOR} ({})\n",
            place.display(),
            floor_state(row)
        ));
    }
    text.push_str(&format!(
        "rwv {} migrates what rwv {MIGRATES_FROM} and later wrote, and nothing older; it \
         wrote nothing.\nchoices:\n",
        env!("CARGO_PKG_VERSION")
    ));
    let mut bridges: Vec<(Release, &str)> = sites
        .iter()
        .filter_map(|(row, _)| match row.route {
            Route::Bridge { release, line } => Some((release, line)),
            Route::Arm(_) | Route::NoBridge => None,
        })
        .collect();
    bridges.sort();
    bridges.dedup();
    for (release, line) in bridges {
        text.push_str(&format!(
            "  migrate it with rwv {release}: install rwv {release} and run\n    {line}\n"
        ));
    }
    text.push_str("  then install this release again and run\n    rwv doctor --migrate");
    crate::refusal::refusal(RefusalKind::Unmigrated, text)
}

/// Every place under the weave whose primary is `primary` that holds state an
/// earlier release wrote. Reads only.
pub fn scan(primary: &Path) -> Vec<Unmigrated> {
    scan_in(LEDGER, primary)
}

fn scan_in(ledger: &'static [Row], primary: &Path) -> Vec<Unmigrated> {
    let views = crate::views::Views::new();
    let mut found = floor_sites(ledger, &views, primary)
        .into_iter()
        .map(|(row, place)| Unmigrated::at(Earlier::BelowFloor(row), &place, Standing::ToDo))
        .collect::<Vec<_>>();
    for arm in Arm::ALL {
        found.extend(arm_sites(&views, primary, arm));
    }
    found
}

fn arm_sites(views: &crate::views::Views, primary: &Path, arm: Arm) -> Vec<Unmigrated> {
    match arm {
        Arm::MarkerName => marker_name::sites(views, primary),
        Arm::IndexPath => index_path::sites(primary),
    }
}

fn floor_sites(
    ledger: &'static [Row],
    views: &crate::views::Views,
    primary: &Path,
) -> Vec<(&'static Row, PathBuf)> {
    let mut found = Vec::new();
    for project in crate::workspace::discover_projects(primary) {
        let roots = std::iter::once(primary.to_path_buf()).chain(
            crate::workweave::linked_workspace_roots(views, primary, &project),
        );
        for root in roots {
            let path = crate::workspace::project_dir(&root, &project)
                .join(crate::manifest::Manifest::FILE_NAME);
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            if let Some(Earlier::BelowFloor(row)) = recognize_in(ledger, Subject::Manifest(&text)) {
                found.push((row, path));
            }
        }
    }
    found.extend(pre_flat::sites(ledger, views, primary));
    found
}

/// `rwv doctor --migrate`, run from `from`: locate the weave, refuse where
/// state older than the floor stands, run every arm in the order its
/// dependencies give, and report what remains.
pub fn run(from: &Path) -> anyhow::Result<crate::check::Verdict> {
    let primary = locate::primary_of(from)?;
    run_in(LEDGER, &primary)
}

fn run_in(ledger: &'static [Row], primary: &Path) -> anyhow::Result<crate::check::Verdict> {
    let views = crate::views::Views::new();
    let below = floor_sites(ledger, &views, primary);
    if !below.is_empty() {
        return Err(floor_refusal(&below));
    }
    let had = Arm::ALL
        .iter()
        .any(|arm| !arm_sites(&views, primary, *arm).is_empty());
    for arm in Arm::ALL {
        let blocker = waiting_on(&views, primary, arm);
        match blocker {
            Some(dep) => {
                for site in arm_sites(&views, primary, arm) {
                    outln!(
                        "[withheld] {}: {}: waiting on {}\n  rwv doctor --migrate",
                        arm.token(),
                        site.place.as_str(),
                        dep.token()
                    );
                }
            }
            None => match arm {
                Arm::MarkerName => marker_name::migrate(&views, primary)?,
                Arm::IndexPath => index_path::migrate(&views, primary)?,
            },
        }
    }
    let remaining = scan_in(ledger, primary);
    if remaining.is_empty() {
        if !had {
            outln!("rwv doctor --migrate: nothing from an earlier release to migrate");
        }
        return Ok(crate::check::Verdict::Pass);
    }
    outln!(
        "rwv doctor --migrate: {} place(s) remain, listed above",
        remaining.len()
    );
    Ok(crate::check::Verdict::Fail)
}

fn to_do(views: &crate::views::Views, primary: &Path, arm: Arm) -> Vec<Unmigrated> {
    arm_sites(views, primary, arm)
        .into_iter()
        .filter(|site| !matches!(site.standing, Standing::Choice { .. }))
        .collect()
}

fn waiting_on(views: &crate::views::Views, primary: &Path, arm: Arm) -> Option<Arm> {
    let mut pending = arm.after().to_vec();
    let mut seen = Vec::new();
    while let Some(dep) = pending.pop() {
        if seen.contains(&dep) {
            continue;
        }
        seen.push(dep);
        if !to_do(views, primary, dep).is_empty() {
            return Some(dep);
        }
        pending.extend_from_slice(dep.after());
    }
    None
}

/// The migration reference page: `template` with `{{FLOOR}}`, `{{ARMS}}` and
/// `{{RETIRED}}` replaced from the registry.
pub fn reference_markdown(template: &str) -> anyhow::Result<String> {
    const FLOOR: &str = "{{FLOOR}}";
    const ARMS: &str = "{{ARMS}}";
    const RETIRED: &str = "{{RETIRED}}";
    for placeholder in [FLOOR, ARMS, RETIRED] {
        if template.matches(placeholder).count() != 1 {
            return Err(crate::untokened!(
                InternalInvariant,
                "the migrations template must hold `{placeholder}` exactly once"
            ));
        }
    }
    let floor = format!(
        "`rwv doctor --migrate` migrates what rwv {MIGRATES_FROM} and later wrote. State \
         only an older release wrote is refused as `unmigrated` `below-floor`, naming the \
         release to migrate it with: rwv {BRIDGE} carries every arm the floor has passed.\n"
    );
    let arms = Arm::ALL
        .iter()
        .map(|arm| {
            let entry = arm.entry();
            let (first, last) = arm.wrote();
            let after = match arm.after() {
                [] => "nothing".to_owned(),
                deps => deps
                    .iter()
                    .map(|dep| format!("`{}`", dep.token()))
                    .collect::<Vec<_>>()
                    .join(", "),
            };
            format!(
                "### `{}`\n\n**Written by** rwv {first} to {last}. **Waits on** {after}.\n\n\
                 **State.** {}\n\n**Why it changed.** {}\n\n**What `--migrate` does.** {}\n\n\
                 **Refused by** {}.\n",
                arm.token(),
                entry.state,
                entry.why,
                entry.effect,
                entry.refused_by
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let retired = {
        let rows = LEDGER
            .iter()
            .map(|row| {
                let route = match row.route {
                    Route::Arm(arm) => format!("`rwv doctor --migrate` (`{}`)", arm.token()),
                    Route::Bridge { release, line } => {
                        format!("rwv {release}: `{line}`")
                    }
                    Route::NoBridge => "none: it reads as damage".to_owned(),
                };
                format!(
                    "| {} | `{}` | {}–{} | {route} |",
                    row.subject.phrase(),
                    row.name,
                    row.wrote.0,
                    row.wrote.1
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        format!("| Subject | Name | Written by | Route |\n|---|---|---|---|\n{rows}\n")
    };
    let mut page = template
        .replace(FLOOR, &floor)
        .replace(ARMS, &arms)
        .replace(RETIRED, &retired);
    if !page.ends_with('\n') {
        page.push('\n');
    }
    Ok(page)
}

/// The `unmigrated` entry of the findings page.
pub fn finding_entry() -> String {
    let sub_kinds = Arm::ALL
        .iter()
        .map(|arm| {
            format!(
                "\n#### `{}`\n\n**Error. Migrated by `rwv doctor --migrate`.** {} See \
                 [`{}`](./migrations.md#{}).\n",
                arm.token(),
                arm.entry().state,
                arm.token(),
                arm.token()
            )
        })
        .collect::<String>();
    format!(
        "### `unmigrated`\n\nState an earlier release wrote, which this release does not \
         read until `rwv doctor --migrate` has migrated it. Every site is reported weave-wide, \
         whatever `--all` says, because the remedy is. Each sub-kind is an arm of \
         [the migration reference](./migrations.md); `below-floor` is state older than any \
         arm migrates.\n\n**What to do:** run `rwv doctor --migrate`. It runs from the \
         primary or from inside any workweave, and `rwv doctor --fix` never runs it.\n{sub_kinds}\n\
         #### `{BELOW_FLOOR}`\n\n**Error. Report-only.** A retired name an earlier release \
         wrote, older than rwv {MIGRATES_FROM}. The finding names the release that migrates it \
         and the line to run there; then install this release again and run `rwv doctor \
         --migrate`. See [the migration reference](./migrations.md).\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROW: Row = Row {
        subject: LedgerSubject::ManifestTable,
        name: "retired",
        wrote: (Release(0, 17, 0), Release(0, 23, 9)),
        route: Route::Bridge {
            release: BRIDGE,
            line: "rwv -C <checkout> doctor --fix",
        },
    };

    static ROWS: [Row; 1] = [ROW];

    fn current() -> Release {
        let part = |text: &str| text.parse::<u16>().expect("a numeric version part");
        Release(
            part(env!("CARGO_PKG_VERSION_MAJOR")),
            part(env!("CARGO_PKG_VERSION_MINOR")),
            part(env!("CARGO_PKG_VERSION_PATCH")),
        )
    }

    fn floor_faults(
        arms: &[(&str, Release, Release)],
        ledger: &[Row],
        migrates_from: Release,
        bridge: Release,
    ) -> Vec<String> {
        let mut faults = Vec::new();
        for (token, first, last) in arms {
            if first > last {
                faults.push(format!("{token} begins after it ends"));
            }
            if *last < migrates_from {
                faults.push(format!("{token} ends below the floor"));
            }
            if *last > current() {
                faults.push(format!("{token} ends after this release"));
            }
        }
        if !(migrates_from <= bridge && bridge <= current()) {
            faults.push("the bridge lies outside the floor and this release".to_owned());
        }
        for row in ledger {
            match row.route {
                Route::Arm(arm) => {
                    let (first, last) = arm.wrote();
                    if row.wrote.0 < first || row.wrote.1 > last {
                        faults.push(format!("{} lies outside {}'s range", row.name, arm.token()));
                    }
                }
                Route::Bridge { .. } | Route::NoBridge => {
                    if row.wrote.1 >= migrates_from {
                        faults.push(format!(
                            "{} has no live arm but ends at or above the floor",
                            row.name
                        ));
                    }
                }
            }
        }
        faults
    }

    fn registry() -> Vec<(String, Release, Release)> {
        Arm::ALL
            .iter()
            .map(|arm| (arm.token(), arm.wrote().0, arm.wrote().1))
            .collect()
    }

    #[test]
    fn every_arm_and_row_lies_within_the_floor() {
        let registry = registry();
        let arms: Vec<_> = registry
            .iter()
            .map(|(token, first, last)| (token.as_str(), *first, *last))
            .collect();
        assert_eq!(
            floor_faults(&arms, LEDGER, MIGRATES_FROM, BRIDGE),
            Vec::<String>::new()
        );
    }

    #[test]
    fn an_arm_ending_below_the_floor_is_a_fault() {
        let broken = [("broken", Release(0, 10, 0), Release(0, 24, 9))];
        assert_eq!(
            floor_faults(&broken, &[], MIGRATES_FROM, BRIDGE),
            vec!["broken ends below the floor".to_owned()]
        );
    }

    #[test]
    fn a_row_with_a_bridge_must_end_below_the_floor() {
        assert!(floor_faults(&[], &ROWS, MIGRATES_FROM, BRIDGE).is_empty());
        assert_eq!(
            floor_faults(&[], &ROWS, Release(0, 20, 0), BRIDGE).len(),
            1,
            "a floor at or below the row's last release leaves it migrating nothing"
        );
    }

    #[test]
    fn every_removed_spelling_was_removed_at_or_after_the_floor() {
        for removal in removed_spellings::REMOVALS {
            assert!(
                removal.removed_in >= MIGRATES_FROM && removal.removed_in <= current(),
                "{} was removed in {}, outside the floor {MIGRATES_FROM} and this release",
                removed_spellings::line(removal),
                removal.removed_in
            );
        }
    }

    #[test]
    fn after_is_acyclic_and_choices_wait_on_arms_not_themselves() {
        fn reaches(from: Arm, target: Arm, seen: &mut Vec<Arm>) -> bool {
            from.after().iter().any(|dep| {
                *dep == target
                    || (!seen.contains(dep) && {
                        seen.push(*dep);
                        reaches(*dep, target, seen)
                    })
            })
        }
        for arm in Arm::ALL {
            assert!(
                !reaches(arm, arm, &mut Vec::new()),
                "{} waits on itself",
                arm.token()
            );
        }
    }

    #[test]
    fn a_manifest_table_a_row_holds_is_recognized_as_below_the_floor() {
        let found = recognize_in(&ROWS, Subject::Manifest("[retired]\nkey = 1\n"));
        assert!(matches!(found, Some(Earlier::BelowFloor(row)) if row.name == "retired"));
        assert!(recognize_in(&ROWS, Subject::Manifest("[workweave]\n")).is_none());
    }

    #[test]
    fn the_lock_workweave_field_is_recognized_and_has_no_bridge() {
        let found = recognize(Subject::Lock(r#"{"workweave":"x","repositories":{}}"#));
        assert!(matches!(
            found,
            Some(Earlier::BelowFloor(row)) if row.route == Route::NoBridge
        ));
        assert!(recognize(Subject::Lock(r#"{"later":1,"repositories":{}}"#)).is_none());
    }

    #[test]
    fn a_branch_below_a_workweaves_flat_name_is_the_pre_flat_shape() {
        let observed = |observed| Subject::WeaveBranch {
            flat: "p--ww",
            observed,
        };
        assert!(matches!(
            recognize(observed("p--ww/x")),
            Some(Earlier::BelowFloor(row)) if matches!(row.route, Route::Bridge { release, .. } if release == Release(0, 25, 0))
        ));
        assert!(recognize(observed("p--ww")).is_none());
        assert!(recognize(observed("p--ww2/x")).is_none());
    }

    fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut files = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    files.push((path.clone(), std::fs::read(&path).unwrap()));
                }
            }
        }
        files.sort();
        files
    }

    #[test]
    fn a_weave_holding_a_below_floor_row_refuses_and_writes_nothing() {
        let tmp = crate::tempdir().unwrap();
        let primary = tmp.path().join("weave");
        let project = primary.join("projects/p");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("rwv.toml"), "[retired]\nkey = 1\n").unwrap();
        std::fs::write(project.join(".rwv-workweave-index"), "{}").unwrap();
        let before = snapshot(tmp.path());

        let err = run_in(&ROWS, &primary).unwrap_err();

        assert_eq!(
            crate::refusal::kind_of(&err),
            Some(RefusalKind::Unmigrated),
            "{err:#}"
        );
        let text = format!("{err:#}");
        assert!(text.contains("unmigrated below-floor"), "{text}");
        assert!(text.contains(&format!("rwv {BRIDGE}")), "{text}");
        assert_eq!(
            snapshot(tmp.path()),
            before,
            "a floor refusal writes nothing"
        );
    }
}
