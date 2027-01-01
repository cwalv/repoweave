//! The one owner of state an earlier release wrote: the arms `rwv doctor
//! --migrate` runs, the retired names that mark state older than any arm
//! still migrates, and the floor between them.
//!
//! A reader that meets state it cannot use hands its own data to
//! [`recognize`] and refuses with what comes back. Nothing outside this
//! module names an arm or branches on a release number.

use crate::path_spelling::WirePath;
use crate::reach::Reach;
use crate::refusal::RefusalKind;
use schemars::JsonSchema;
use serde::Serialize;
use std::path::{Path, PathBuf};

mod branch_records;
mod content;
mod digests_format;
mod dropped_key;
mod gita;
mod history_unset;
mod hold;
mod index_path;
mod locate;
mod lock_driver;
mod marker_name;
mod member_keys;
#[cfg(test)]
mod model_link;
mod op_record;
mod pre_flat;
pub mod removed_spellings;
mod shut_out;
mod starting_state_refs;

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
    MemberKeys,
    DiscardUnrecognized,
    GitaIntegration,
    LockDriver,
    DigestsFormat,
    OpRecordSchema,
    StartingStateRefs,
    BranchRecords,
    HistoryUnset,
}

/// What an arm's page entry says.
struct ArmEntry {
    state: &'static str,
    why: &'static str,
    effect: &'static str,
    refused_by: &'static str,
}

impl Arm {
    const ALL: [Arm; 11] = [
        Arm::MarkerName,
        Arm::IndexPath,
        Arm::OpRecordSchema,
        Arm::MemberKeys,
        Arm::DiscardUnrecognized,
        Arm::GitaIntegration,
        Arm::LockDriver,
        Arm::StartingStateRefs,
        Arm::BranchRecords,
        Arm::DigestsFormat,
        Arm::HistoryUnset,
    ];

    fn token(self) -> String {
        crate::wire_token::wire_token(&self)
    }

    fn wrote(self) -> (Release, Release) {
        match self {
            Arm::MarkerName => (Release(0, 17, 0), Release(0, 25, 0)),
            Arm::IndexPath => (Release(0, 13, 0), Release(0, 25, 0)),
            Arm::MemberKeys => (Release(0, 17, 0), Release(0, 25, 0)),
            Arm::DiscardUnrecognized => (Release(0, 27, 1), Release(0, 27, 1)),
            Arm::GitaIntegration => (Release(0, 1, 0), Release(0, 28, 4)),
            Arm::LockDriver => (Release(0, 13, 0), Release(0, 28, 2)),
            Arm::DigestsFormat => (Release(0, 14, 0), Release(0, 28, 4)),
            Arm::OpRecordSchema => (Release(0, 6, 0), Release(0, 28, 4)),
            Arm::StartingStateRefs => (Release(0, 5, 0), Release(0, 25, 0)),
            Arm::BranchRecords => (Release(0, 9, 0), Release(0, 25, 0)),
            Arm::HistoryUnset => (Release(0, 17, 0), Release(0, 26, 1)),
        }
    }

    fn after(self) -> &'static [Arm] {
        match self {
            Arm::MarkerName => &[],
            Arm::IndexPath => &[Arm::MarkerName],
            Arm::OpRecordSchema => &[Arm::MarkerName, Arm::IndexPath],
            Arm::StartingStateRefs => &[Arm::OpRecordSchema],
            Arm::BranchRecords => &[Arm::OpRecordSchema],
            Arm::HistoryUnset => &[
                Arm::MemberKeys,
                Arm::DiscardUnrecognized,
                Arm::GitaIntegration,
                Arm::LockDriver,
                Arm::DigestsFormat,
                Arm::BranchRecords,
            ],
            Arm::DigestsFormat => &[
                Arm::MemberKeys,
                Arm::DiscardUnrecognized,
                Arm::GitaIntegration,
            ],
            Arm::MemberKeys | Arm::DiscardUnrecognized | Arm::GitaIntegration | Arm::LockDriver => {
                &[Arm::OpRecordSchema]
            }
        }
    }

    /// The arms a printed choice's verb reads where it runs, beyond `after`.
    #[cfg(test)]
    fn needs(self) -> &'static [Arm] {
        match self {
            Arm::HistoryUnset => &[
                Arm::MemberKeys,
                Arm::DiscardUnrecognized,
                Arm::GitaIntegration,
                Arm::LockDriver,
                Arm::DigestsFormat,
                Arm::BranchRecords,
            ],
            Arm::MarkerName
            | Arm::IndexPath
            | Arm::OpRecordSchema
            | Arm::MemberKeys
            | Arm::DiscardUnrecognized
            | Arm::GitaIntegration
            | Arm::LockDriver
            | Arm::DigestsFormat
            | Arm::StartingStateRefs
            | Arm::BranchRecords => &[],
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
                         neither records a name for is not migrated: `rwv doctor --migrate` \
                         lists it as withheld, with the \
                         `rwv workweave create <name> --project <project> --dir <dir>` line, \
                         run in the parent the marker records, that names the workweave and keeps what it holds, \
                         and fails until that has run; `rwv doctor` reports it as an unreadable \
                         marker.",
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
            Arm::MemberKeys => &ArmEntry {
                state: "A member entry of `rwv.toml` that names `version` where `branch` is \
                        now expected, or `submodules` where `recurse-submodules` is.",
                why: "The keys were renamed so each says what it holds: the branch a member \
                      tracks, and whether its submodules are recursed into.",
                effect: "Renames the keys in place, keeping the file's comments and key order: \
                         `version` becomes `branch`, `submodules = \"skip\"` becomes \
                         `recurse-submodules = false`, and `submodules = \"local\"`, which is \
                         what an absent `recurse-submodules` means, is dropped. It writes the \
                         working file and the project's HEAD commit of it, and commits only \
                         that, in one commit: any other edit to `rwv.toml`, and any edit to \
                         another file, stays uncommitted where it was. It withholds the commit \
                         while a rebase, merge or cherry-pick is in progress in the project \
                         repo. A value of `submodules` other than `\"local\"` or `\"skip\"`, or \
                         an entry that names both a key and its replacement, is not guessed \
                         at: the line names it and leaves the file. Every commit that still \
                         names the keys is read through the same rename, never rewritten.",
                refused_by: "every verb that reads the project's `rwv.toml`",
            },
            Arm::DiscardUnrecognized => &ArmEntry {
                state: "A `discard-unrecognized` key in the `[workweave]` table of `rwv.toml`, \
                        and any `ignore-if-unknown` entry that names it.",
                why: "Removing what nothing declares disposable at a workweave's root is asked \
                      for on each run, with `--discard-unrecognized` on `rwv workweave delete`, \
                      so no setting holds it.",
                effect: "Removes the key and the `ignore-if-unknown` entries that name it, in \
                         the working file and in HEAD's, committing only that, together with \
                         what `member-keys` rewrites in the same file.",
                refused_by: "every verb that reads the project's `rwv.toml`",
            },
            Arm::GitaIntegration => &ArmEntry {
                state: "A table `[integrations.gita]` in `rwv.toml`, on or off, for an \
                        integration rwv no longer has.",
                // rwv-advice: not-an-invocation
                why: "`rwv each` runs a command in every repo and `rwv status` shows where each \
                      stands. gita keeps its own list of repos, which `gita add` writes.",
                effect: "Removes the table, in the working file and in HEAD's, committing only \
                         that, together with what `member-keys` rewrites in the same file. \
                         Then removes the weave-root links `gita/repos.csv` and \
                         `gita/groups.csv`, and the project's `gita/repos.csv` where git does \
                         not track it and it lists the members as rwv would. \
                         `gita/groups.csv` stays and is the project's own.",
                refused_by: "every verb that reads the project's `rwv.toml`",
            },
            Arm::LockDriver => &ArmEntry {
                state: "`.gitattributes` assigns `rwv.lock` `merge=rwv-ours`, or the clone's \
                        config defines `merge.rwv-ours` for it, or defines \
                        `merge.rwv-lock.driver` as another command than this release's.",
                why: "The `rwv-ours` driver kept one side of every lock merge, so the lock lost \
                      the other side's pins. The `rwv-lock` driver merges pins three-way, and a \
                      command for it that is `rwv lock --merge-driver` alone leaves one side in \
                      `rwv.lock`, unmarked, where git finds no `rwv` to run.",
                effect: "Replaces the lock's line in HEAD's `.gitattributes` with `rwv.lock \
                         merge=rwv-lock`, last in the file, committing only that, and in the \
                         working file with its other edits in place; installs the `rwv-lock` \
                         definition in the clone's config, then unsets the superseded keys. A \
                         missing line or definition is not this state: `rwv doctor --fix` \
                         sets it up. It withholds the commit while a rebase, merge or \
                         cherry-pick is in progress in the project repo.",
                refused_by: "every verb that writes the project repo or its lock",
            },
            Arm::DigestsFormat => &ArmEntry {
                state: "A project's `.rwv-owned-digests`, in a workspace's project directory, \
                        that records which generated files rwv accepted and not what rwv last \
                        wrote: it has no `last-wrote` field.",
                why: "A file, or rwv's part of one, that is as rwv last wrote it may be \
                      written again without a question, and one that is not may hold an edit \
                      of yours. The record tells the two apart.",
                effect: "Adds `last-wrote`, in every workspace for every project, and asks \
                         nothing. rwv's part of a file, a generated file and a \
                         `[workweave]` copy count as rwv's where they are as committed, as \
                         rwv would write them now, or as the file they were copied from; an \
                         uncommitted pin where it is the commit the member stands on. A \
                         generated file of an enabled integration, or rwv's part of a file, \
                         that is none of these is kept as a restore point first. Everything \
                         else is taken for yours and left as it is. One list names what was \
                         kept and what was taken for yours: before rwv writes there, it asks \
                         or keeps a restore point. Every digest recorded before is \
                         kept. It activates nothing and installs no hooks. A project with no \
                         record gets one where something of rwv's stands uncommitted in it. \
                         Where rwv can't tell the files of a checkout apart, its record begins \
                         anew with the digests recorded before, and the line says so. rwv \
                         0.28.4 doesn't read this record, so every checkout gets it or, where \
                         an `rwv.toml` doesn't read, none does; then the `.rwv-op-lease` that \
                         keeps 0.28.4 out is laid at the root of each workspace.",
                refused_by: "every verb that writes, in a workspace where a project has such a \
                             record; what ends a stopped operation, `rwv doctor` and the \
                             `--dry-run` of `rwv push` run",
            },
            Arm::OpRecordSchema => &ArmEntry {
                state: "A `.rwv-op` operation record, or an `.rwv-op-lease`, that an earlier \
                        release wrote: a record with no schema or in schema 8, 9, 10 or 11, a \
                        lease with no schema or in schema 1.",
                why: "An operation record is read only by the release that wrote its schema: \
                      this release can neither resume an earlier one nor roll it back, so \
                      what it holds is released by discarding it.",
                effect: "Says that the release that wrote the record can still end the \
                         operation whole, with `--continue` or `rwv abort`. Prints the line \
                         that discards the record, `rwv -C <workspace> abort \
                         --discard-unreadable-record`, for where that release cannot be had, \
                         and runs nothing: the discard moves nothing back, so it is the \
                         operator's to choose. An operation that holds several workspaces is \
                         named once, where its record is, and the one line releases them all. \
                         While one stands in any workspace of the weave, or a record or lease \
                         nobody can read, nothing below is migrated anywhere, so that the \
                         release that wrote it can still end it.",
                refused_by: "every verb that finds the workspace held by the operation, and \
                             `rwv abort`",
            },
            Arm::StartingStateRefs => &ArmEntry {
                state: "A starting-state ref in rwv's `pre-abort` namespace, or one in its \
                        `pre-op` namespace with nothing below the operation's key, in a \
                        project's store or a member's.",
                why: "A starting state is filed one ref per thing it saved, under its \
                      operation's key, so it can be listed and put back; the refs an earlier \
                      release filed hold one commit each and no more.",
                effect: "Keeps each commit no branch reaches as a restore point, reusing the \
                         one that already holds it, then drops the ref. Nothing is lost: \
                         `rwv restore-point list` names what was kept.",
                refused_by: "no verb; `rwv doctor` reports it",
            },
            Arm::BranchRecords => &ArmEntry {
                state: "A branch that a workspace of the weave stands on, and that holds no \
                        record of how it lands: the branch each project's primary checkout \
                        stands on, or the branch of a workweave its project's index records.",
                why: "A weave branch's record says whether it is declared, tracked by \
                      `rwv.toml`, or a feature, and the branch it lands into; the verbs that \
                      pin, align or land read it.",
                effect: "Writes the record: the primary's branch `declared`, and each \
                         workweave's branch a feature onto the branch its recorded parent \
                         workspace stands on, as `rwv workweave create` records a new seat. It \
                         writes only where the branch holds no record, so it never replaces \
                         one, and records nothing for a branch no workspace stands on.",
                refused_by: "every verb that reads the record of the branch it stands on",
            },
            Arm::HistoryUnset => &ArmEntry {
                state: "A branch that other branches land into, checked out in a workspace \
                        whose `rwv.toml` gives no top-level `history`.",
                why: "`history` says how a landing composes work onto its target, `linear`, \
                      `merge` or `ff-only`; a weave that gave none is asked, because the \
                      choice changes the target's history and is never defaulted.",
                effect: "Prints the line that sets it, `rwv -C <workspace> branch set-history --project <project> \
                         <linear|merge|ff-only>`, once every other arm has migrated what that \
                         verb reads, and runs nothing.",
                refused_by: "`rwv sync` and `rwv land` onto the target",
            },
        }
    }
}

/// How a retired name is found in the state of a subject.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LedgerSubject {
    ManifestTable,
    LockField,
    LockPin,
    WeaveBranch,
}

impl LedgerSubject {
    fn phrase(self) -> &'static str {
        match self {
            LedgerSubject::ManifestTable => "a table of `rwv.toml`",
            LedgerSubject::LockField => "a field of `rwv.lock`",
            LedgerSubject::LockPin => "the `version` of an `rwv.lock` entry",
            LedgerSubject::WeaveBranch => "a workweave branch shaped",
        }
    }

    fn stated(self, name: &str) -> String {
        match self {
            LedgerSubject::LockPin => format!("an `rwv.lock` entry pinned by {name}"),
            _ => format!("{} `{name}`", self.phrase()),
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    subject: LedgerSubject,
    name: &'static str,
    wrote: (Release, Release),
    route: Route,
    by_hand: Option<ByHand>,
}

/// The edit a row's bridge makes to a project file, made by hand where an
/// operation of this release stands and no earlier release may run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ByHand {
    /// Remove the `[lock]` table, which holds no pins: `rwv.lock` records
    /// them.
    RemoveLockTable,
    /// Pin each entry pinned by a name at the commit id the name resolves
    /// to.
    PinNamesById,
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
        by_hand: Some(ByHand::RemoveLockTable),
    },
    Row {
        subject: LedgerSubject::LockField,
        name: "workweave",
        wrote: (Release(0, 1, 0), Release(0, 16, 0)),
        route: Route::NoBridge,
        by_hand: None,
    },
    Row {
        subject: LedgerSubject::LockPin,
        name: "a tag or branch name",
        wrote: (Release(0, 1, 0), Release(0, 23, 0)),
        route: Route::Bridge {
            release: BRIDGE,
            line: "rwv -C <checkout> lock --commit --project <project>",
        },
        by_hand: Some(ByHand::PinNamesById),
    },
    Row {
        subject: LedgerSubject::WeaveBranch,
        name: "<project>--<name>/<segment>",
        wrote: (Release(0, 1, 0), Release(0, 15, 0)),
        route: Route::Bridge {
            release: Release(0, 25, 0),
            line: "rwv doctor --fix --all",
        },
        by_hand: None,
    },
];

/// What a reader learns from [`recognize`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
            Earlier::Arm(Arm::OpRecordSchema) => {
                let (first, last) = Arm::OpRecordSchema.wrote();
                crate::refusal::under_verb(
                    RefusalKind::Unmigrated,
                    vec![format!(
                        "{}: unmigrated {} ({}, which rwv {first}–{last} wrote). The release \
                         that wrote it can still end it whole, with `--continue` or `rwv \
                         abort`; where that release cannot be had, `rwv doctor --migrate` \
                         prints the line that discards it, which moves nothing back, from \
                         here or from anywhere in the weave:",
                        at.display(),
                        Arm::OpRecordSchema.token(),
                        Arm::OpRecordSchema.entry().state.trim_end_matches('.'),
                    )],
                    "  rwv doctor --migrate".to_owned(),
                )
            }
            Earlier::Arm(arm) => {
                let (first, last) = arm.wrote();
                crate::refusal::under_verb(
                    RefusalKind::Unmigrated,
                    vec![format!(
                        "{}: unmigrated {} ({}, which rwv {first}–{last} wrote). \
                         `rwv doctor --migrate` migrates it, from here or from anywhere in \
                         the weave:",
                        at.display(),
                        arm.token(),
                        arm.entry().state.trim_end_matches('.'),
                    )],
                    "  rwv doctor --migrate".to_owned(),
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
                FloorSite::at(row, PathBuf::from(self.place.as_str())).sentence()
            ),
            (Standing::Choice { line }, Earlier::Arm(Arm::OpRecordSchema)) => format!(
                "only the operator can name it; {}\n  {line}",
                op_record::WRITER_ENDS_IT
            ),
            (Standing::Choice { line }, _) => {
                format!("only the operator can name it:\n  {line}")
            }
            _ => "`rwv doctor --migrate` migrates it:\n  rwv doctor --migrate".to_owned(),
        };
        format!(
            "{}: unmigrated {}: {what}. {then}",
            crate::path_spelling::printed_path(self.place.as_str()).display(),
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
    LockDriver(crate::vcs::LockDriverSetup),
    Ledger(&'a str),
    OpRecord(&'a str),
    OpLease(&'a str),
    Branch { dir: &'a Path, name: &'a str },
    History(Option<crate::manifest::History>),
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
        Subject::Branch { dir, name } => {
            branch_records::recognizes(dir, name).then_some(Earlier::Arm(Arm::BranchRecords))
        }
        Subject::History(recorded) => recorded
            .is_none()
            .then_some(Earlier::Arm(Arm::HistoryUnset)),
        Subject::OpRecord(json) => {
            op_record::recognizes_record(json).then_some(Earlier::Arm(Arm::OpRecordSchema))
        }
        Subject::OpLease(json) => {
            op_record::recognizes_lease(json).then_some(Earlier::Arm(Arm::OpRecordSchema))
        }
        Subject::Ledger(text) => {
            digests_format::recognizes(text).then_some(Earlier::Arm(Arm::DigestsFormat))
        }
        Subject::LockDriver(setup) => {
            lock_driver::recognizes(setup).then_some(Earlier::Arm(Arm::LockDriver))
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
                .or_else(|| {
                    if member_keys::recognizes(text) {
                        Some(Earlier::Arm(Arm::MemberKeys))
                    } else {
                        let dropped = dropped_key::recognized(text);
                        dropped.first().copied().map(Earlier::Arm)
                    }
                })
        }
        Subject::Lock(text) => {
            let serde_json::Value::Object(held) = serde_json::from_str(text).ok()? else {
                return None;
            };
            ledger
                .iter()
                .find(|row| match row.subject {
                    LedgerSubject::LockField => held.contains_key(row.name),
                    LedgerSubject::LockPin => pinned_by_name(&held),
                    _ => false,
                })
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

/// Refuse where a project of the workspace at `root` has a record of generated files
/// that an earlier release wrote: it tells that the weave isn't migrated, for that
/// release and every one before it wrote one. Returns what this release left there.
pub(crate) fn refuse_unmigrated_workspace(root: &Path) -> anyhow::Result<crate::shut_out::Left> {
    use crate::shut_out::Left;
    let mut left = Left::NoProject;
    for project in crate::workspace::discover_projects(root) {
        if left == Left::NoProject {
            left = Left::NoRecord;
        }
        let dir = crate::workspace::project_dir(root, &project);
        let ledger = crate::owned_state::ledger_path(&dir);
        let Ok(text) = ledger.read_to_string() else {
            continue;
        };
        if let Some(earlier) = recognize(Subject::Ledger(&text)) {
            return Err(earlier.refusal(&ledger.reported()));
        }
        left = Left::Record;
    }
    Ok(left)
}

/// Whether `held` is a lock with an entry whose `version` is not a commit id,
/// and that would read with every such `version` a commit id.
fn pinned_by_name(held: &serde_json::Map<String, serde_json::Value>) -> bool {
    let mut held = held.clone();
    let Some(serde_json::Value::Object(entries)) = held.get_mut("repositories") else {
        return false;
    };
    let mut named = false;
    for version in entries
        .values_mut()
        .filter_map(|entry| entry.get_mut("version"))
    {
        if version
            .as_str()
            .is_some_and(|name| crate::vcs::CommitId::parse(name).is_err())
        {
            *version = serde_json::Value::String("0".repeat(40));
            named = true;
        }
    }
    named
        && serde_json::from_value::<crate::manifest::LockFile>(serde_json::Value::Object(held))
            .is_ok()
}

/// The refusal of a reader of the lock `text` at `at`, where it holds state
/// only an earlier release wrote and an earlier release migrates.
pub fn earlier_lock(text: &str, at: &Path) -> Option<anyhow::Error> {
    match recognize(Subject::Lock(text))? {
        Earlier::BelowFloor(row) if matches!(row.route, Route::Bridge { .. }) => {
            Some(floor_refusal(&[(row, at.to_path_buf())]))
        }
        _ => None,
    }
}

/// `rwv.toml` at a commit other than a checkout's working state, read
/// through the transforms of the arms that migrate it.
pub fn historical(manifest_text: &str) -> std::borrow::Cow<'_, str> {
    let mut text = std::borrow::Cow::Borrowed(manifest_text);
    if let Ok(Some(next)) = member_keys::transform(&text) {
        text = std::borrow::Cow::Owned(next);
    }
    if let Some(next) = dropped_key::transform(&text) {
        text = std::borrow::Cow::Owned(next);
    }
    text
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
        "{}, which rwv {}–{} wrote",
        row.subject.stated(row.name),
        row.wrote.0,
        row.wrote.1
    )
}

/// The project checkout `place` is, or holds a file of: a project's directory
/// in a weave's `projects` tree.
struct ProjectCheckout {
    dir: PathBuf,
    project: crate::naming::ProjectName,
}

impl ProjectCheckout {
    fn holding(place: &Path) -> Option<Self> {
        crate::workspace::enclosing_weaves(place, crate::workspace::WeaveSearch::AbovePath)
            .find_map(|root| {
                let (project, dir) = crate::workspace::project_holding(root, place)?;
                Some(ProjectCheckout { dir, project })
            })
    }
}

/// Where a bridge line for state below the floor runs.
enum Bridgehead {
    Checkout(ProjectCheckout),
    /// The checkout's own file, in a workspace an operation of this release
    /// holds: the bridge's edit is made by hand and the operation goes on.
    Stopped(ProjectCheckout, StoppedOp),
    NoCheckoutOn(crate::vcs::CommitId),
    Unplaced,
}

/// An operation of this release standing in a workspace, and where it
/// resumes.
struct StoppedOp {
    workspace: PathBuf,
    verb: crate::op_state::OpVerb,
}

impl StoppedOp {
    fn holding(checkout: &ProjectCheckout) -> Option<Self> {
        let workspace = crate::workspace::root_of_project_dir(&checkout.dir, &checkout.project)?;
        let owner = crate::op_state::resolve_to_owner(&workspace).ok()??;
        Some(StoppedOp {
            workspace: owner.owner_workspace.as_path().to_path_buf(),
            verb: owner.record.verb,
        })
    }
}

/// One place holding state below the floor, and where its bridge runs.
struct FloorSite {
    row: &'static Row,
    place: PathBuf,
    bridgehead: Bridgehead,
}

impl FloorSite {
    fn at(row: &'static Row, place: PathBuf) -> Self {
        let bridgehead = match ProjectCheckout::holding(&place) {
            None => Bridgehead::Unplaced,
            Some(at) => {
                let own_file = place.parent() == Some(at.dir.as_path());
                match StoppedOp::holding(&at).filter(|_| own_file && row.by_hand.is_some()) {
                    Some(op) => Bridgehead::Stopped(at, op),
                    None => Bridgehead::Checkout(at),
                }
            }
        };
        FloorSite {
            row,
            place,
            bridgehead,
        }
    }

    /// The bridge line as the operator runs it for this state, the ledger's
    /// `<checkout>` and `<project>` filled with its checkout's; `None` where
    /// the line needs a checkout and no checkout holds the state.
    fn bridge(&self) -> Option<(Release, String)> {
        let Route::Bridge { release, line } = self.row.route else {
            return None;
        };
        if !line.contains("<checkout>") && !line.contains("<project>") {
            return Some((release, line.to_owned()));
        }
        match &self.bridgehead {
            Bridgehead::Checkout(at) => Some((
                release,
                line.replace("<checkout>", &crate::workspace::quoted(&at.dir))
                    .replace("<project>", at.project.as_str()),
            )),
            Bridgehead::Unplaced => Some((release, line.to_owned())),
            Bridgehead::NoCheckoutOn(_) | Bridgehead::Stopped(..) => None,
        }
    }

    /// The bridge's edit made by hand in the checkout's file, then the file
    /// marked resolved and the stopped operation resumed: `None` unless an
    /// operation of this release stands where the file is.
    fn by_hand(&self) -> Option<Vec<String>> {
        let Bridgehead::Stopped(at, op) = &self.bridgehead else {
            return None;
        };
        let Route::Bridge { release, .. } = self.row.route else {
            return None;
        };
        let file = self.place.display();
        let (edits, marked): (Vec<String>, crate::vcs::Args) = match self.row.by_hand? {
            ByHand::RemoveLockTable => (
                vec![format!(
                    "remove the `[lock]` table from {file}: it holds no pins, which rwv.lock \
                     records, and rwv {release}'s migration removes it whole"
                )],
                &[crate::manifest::Manifest::FILE_NAME],
            ),
            ByHand::PinNamesById => (
                names_pinned(&std::fs::read_to_string(&self.place).unwrap_or_default())
                    .into_iter()
                    .map(|(member, vcs, name)| pin_by_id(&file, at, &member, vcs, &name))
                    .collect(),
                &[crate::manifest::LockFile::FILE_NAME],
            ),
        };
        let vcs = crate::vcs::project_vcs();
        let mut lines = edits;
        lines.push(crate::vcs::spelled_in(
            vcs.as_ref(),
            crate::vcs::Action::MarkResolved(marked),
            &at.dir,
        ));
        lines.push(crate::op_state::resume_command_at(op.verb, &op.workspace));
        Some(lines)
    }

    fn sentence(&self) -> String {
        if let Some(lines) = self.by_hand() {
            return format!(
                "an operation stands where it is, so make the migration's edit by hand and go \
                 on: {}",
                lines
                    .iter()
                    .map(|line| format!("`{line}`"))
                    .collect::<Vec<_>>()
                    .join(", then ")
            );
        }
        match (self.row.route, self.bridge(), &self.bridgehead) {
            (Route::Bridge { .. }, Some((release, line)), _) => {
                format!("migrate it with rwv {release}: `{line}`")
            }
            (Route::Bridge { .. }, None, Bridgehead::NoCheckoutOn(commit)) => {
                no_checkout_on(commit)
            }
            (Route::Arm(arm), _, _) => {
                format!("`rwv doctor --migrate` migrates it ({})", arm.token())
            }
            _ => "no release migrates it".to_owned(),
        }
    }
}

/// Each entry of the lock `text` pinned by something other than a commit id:
/// its member, the VCS it names, and the name.
fn names_pinned(text: &str) -> Vec<(String, crate::manifest::VcsType, String)> {
    let Ok(serde_json::Value::Object(held)) = serde_json::from_str(text) else {
        return Vec::new();
    };
    let Some(serde_json::Value::Object(entries)) = held.get("repositories") else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|(member, entry)| {
            let name = entry.get("version")?.as_str()?;
            if crate::vcs::CommitId::parse(name).is_ok() {
                return None;
            }
            let vcs = serde_json::from_value(entry.get("type")?.clone()).ok()?;
            Some((member.clone(), vcs, name.to_owned()))
        })
        .collect()
}

/// The edit pinning `member` of the lock `file` by the commit id `name`
/// resolves to in the member's checkout beside the project checkout
/// `checkout`, or saying how to find it where that checkout does not
/// resolve it.
fn pin_by_id(
    file: &dyn std::fmt::Display,
    checkout: &ProjectCheckout,
    member: &str,
    vcs: crate::manifest::VcsType,
    name: &str,
) -> String {
    let workspace = crate::workspace::root_of_project_dir(&checkout.dir, &checkout.project);
    let member_dir = workspace.map(|workspace| workspace.join(member));
    let resolved = member_dir.as_deref().map(|dir| {
        crate::views::Views::new()
            .handle(crate::vcs::vcs_for(vcs).as_ref(), dir)
            .and_then(|handle| handle.resolve(&crate::vcs::Spelled::in_lock(name)))
    });
    let set = format!("in {file}, set the `version` of `{member}` from `{name}` to");
    match (resolved, member_dir) {
        (Some(Ok(Some(id))), Some(dir)) => format!(
            "{set} {id}, the commit `{name}` names in {}",
            crate::workspace::quoted(&dir)
        ),
        (Some(Ok(None)), Some(dir)) => format!(
            "{set} the commit id it named: `{name}` names no commit in {}, so take it from a \
             clone where `{name}` still names it",
            crate::workspace::quoted(&dir)
        ),
        (Some(Err(why)), _) => format!(
            "{set} the commit id it named: {why}, so take it from a clone where `{name}` names \
             one commit"
        ),
        _ => format!("{set} the commit id it named, from a clone where `{name}` still names it"),
    }
}

fn no_checkout_on(commit: &crate::vcs::CommitId) -> String {
    format!(
        "no project checkout stands on commit {}, and no release rewrites a commit none stands \
         on, so the operation needs a branch whose commits hold none of it",
        commit.short()
    )
}

/// The refusal of a reader of `text`, `rwv.toml` as `commit` in the project
/// repo at `dir` holds it, where that is state below the floor: its bridge
/// names the checkout standing on `commit`, or says that none does.
pub fn refuse_manifest_at_commit(
    text: &str,
    dir: &Path,
    commit: &crate::vcs::CommitId,
) -> Option<anyhow::Error> {
    let Some(Earlier::BelowFloor(row)) = recognize(Subject::Manifest(text)) else {
        return None;
    };
    Some(refusal_at_commit(
        row,
        dir,
        crate::manifest::Manifest::FILE_NAME,
        commit,
    ))
}

/// The refusal of a reader of the lock `text` as `commit` in the project
/// repo at `dir` holds it, where it holds state only an earlier release
/// wrote and an earlier release migrates.
pub fn earlier_lock_at_commit(
    text: &str,
    dir: &Path,
    commit: &crate::vcs::CommitId,
) -> Option<anyhow::Error> {
    match recognize(Subject::Lock(text))? {
        Earlier::BelowFloor(row) if matches!(row.route, Route::Bridge { .. }) => Some(
            refusal_at_commit(row, dir, crate::manifest::LockFile::FILE_NAME, commit),
        ),
        _ => None,
    }
}

fn refusal_at_commit(
    row: &'static Row,
    dir: &Path,
    file: &str,
    commit: &crate::vcs::CommitId,
) -> anyhow::Error {
    let place = PathBuf::from(format!(
        "{} at commit {}",
        dir.join(file).display(),
        commit.short()
    ));
    let bridgehead =
        match crate::lock::checkout_on(dir, commit).and_then(|at| ProjectCheckout::holding(&at)) {
            Some(at) => Bridgehead::Checkout(at),
            None => Bridgehead::NoCheckoutOn(commit.clone()),
        };
    floor_refusal_of(&[FloorSite {
        row,
        place,
        bridgehead,
    }])
}

/// The refusal of a reader of `text`, `rwv.toml` as the project checkout at
/// `dir` holds it beyond its working file, where that is state below the
/// floor.
pub fn refuse_manifest_in_checkout(text: &str, dir: &Path) -> Option<anyhow::Error> {
    match recognize(Subject::Manifest(text))? {
        Earlier::BelowFloor(row) => Some(floor_refusal_of(&[FloorSite::at(
            row,
            dir.join(crate::manifest::Manifest::FILE_NAME),
        )])),
        Earlier::Arm(_) => None,
    }
}

/// The refusal of a reader of `text`, an `rwv.toml` no checkout holds as a
/// file of its own (a side of a merge), where that is state below the floor:
/// no bridge migrates it.
pub fn refuse_manifest_in_no_checkout(text: &str) -> Option<anyhow::Error> {
    let Some(Earlier::BelowFloor(row)) = recognize(Subject::Manifest(text)) else {
        return None;
    };
    Some(crate::refusal::under_verb(
        RefusalKind::Unmigrated,
        vec![format!(
            "rwv.toml: unmigrated {BELOW_FLOOR} ({}); it is no checkout's file, so no release \
             migrates it",
            floor_state(row)
        )],
        String::new(),
    ))
}

fn floor_refusal(sites: &[(&'static Row, PathBuf)]) -> anyhow::Error {
    let sites: Vec<FloorSite> = sites
        .iter()
        .map(|(row, place)| FloorSite::at(row, place.clone()))
        .collect();
    floor_refusal_of(&sites)
}

fn floor_refusal_of(sites: &[FloorSite]) -> anyhow::Error {
    let heads: Vec<String> = sites
        .iter()
        .map(|site| {
            format!(
                "{}: unmigrated {BELOW_FLOOR} ({})",
                site.place.display(),
                floor_state(site.row)
            )
        })
        .collect();
    let mut text = String::new();
    text.push_str(&format!(
        "rwv {} migrates what rwv {MIGRATES_FROM} and later wrote, and nothing older; it \
         wrote nothing.\nchoices:\n",
        env!("CARGO_PKG_VERSION")
    ));
    let mut bridges: Vec<(Release, String)> = sites.iter().filter_map(FloorSite::bridge).collect();
    bridges.sort();
    bridges.dedup();
    let mut stranded: Vec<String> = sites
        .iter()
        .filter_map(|site| match (&site.bridgehead, site.bridge()) {
            (Bridgehead::NoCheckoutOn(commit), None) => Some(no_checkout_on(commit)),
            _ => None,
        })
        .collect();
    stranded.sort();
    stranded.dedup();
    for line in &stranded {
        text.push_str(&format!("  {line}\n"));
    }
    for (site, lines) in sites
        .iter()
        .filter_map(|site| site.by_hand().map(|lines| (site, lines)))
    {
        let Bridgehead::Stopped(_, op) = &site.bridgehead else {
            continue;
        };
        text.push_str(&format!(
            "  an operation stands in {}, so no earlier release runs there: make the edit its \
             migration makes by hand, mark the file resolved, and go on\n",
            crate::workspace::quoted(&op.workspace)
        ));
        for line in lines {
            text.push_str(&format!("    {line}\n"));
        }
        text.push_str(&format!(
            "  or abandon the operation\n    {}\n",
            crate::op_state::abort_command_at(&op.workspace)
        ));
    }
    for (release, line) in &bridges {
        text.push_str(&format!(
            "  migrate it with rwv {release}: install rwv {release} and run\n    {line}\n"
        ));
    }
    if !bridges.is_empty() {
        text.push_str("  then install this release again and run\n    rwv doctor --migrate");
    }
    crate::refusal::under_verb(RefusalKind::Unmigrated, heads, text.trim_end().to_owned())
}

/// Every place under the weave whose primary is `primary` that holds state an
/// earlier release wrote. Reads only.
pub fn scan(
    views: &crate::views::Views,
    primary: &Path,
    reach: &crate::reach::Reach,
) -> Vec<Unmigrated> {
    scan_in(LEDGER, views, primary, reach)
}

fn scan_in(
    ledger: &'static [Row],
    views: &crate::views::Views,
    primary: &Path,
    reach: &crate::reach::Reach,
) -> Vec<Unmigrated> {
    let mut found = floor_sites(ledger, views, primary, reach)
        .into_iter()
        .map(|(row, place)| Unmigrated::at(Earlier::BelowFloor(row), &place, Standing::ToDo))
        .collect::<Vec<_>>();
    for arm in Arm::ALL {
        found.extend(arm_sites(views, primary, arm, reach));
    }
    found
}

fn arm_sites(
    views: &crate::views::Views,
    primary: &Path,
    arm: Arm,
    reach: &crate::reach::Reach,
) -> Vec<Unmigrated> {
    match arm {
        Arm::MarkerName => marker_name::sites(views, primary, reach),
        Arm::IndexPath => index_path::sites(primary, reach),
        Arm::MemberKeys | Arm::DiscardUnrecognized | Arm::GitaIntegration => {
            content::sites(views, primary, arm, reach)
        }
        Arm::LockDriver => lock_driver::sites(views, primary, reach),
        Arm::DigestsFormat => digests_format::sites(views, primary, reach),
        Arm::OpRecordSchema => op_record::sites(views, primary, reach),
        Arm::StartingStateRefs => starting_state_refs::sites(views, primary, reach),
        Arm::BranchRecords => branch_records::sites_found(views, primary, reach),
        Arm::HistoryUnset => history_unset::sites_found(views, primary, reach),
    }
}

fn floor_sites(
    ledger: &'static [Row],
    views: &crate::views::Views,
    primary: &Path,
    reach: &crate::reach::Reach,
) -> Vec<(&'static Row, PathBuf)> {
    let mut found = Vec::new();
    for project in reach.projects(primary) {
        for root in reach.workspaces_of(views, primary, &project) {
            let dir = crate::workspace::project_dir(&root, &project);
            let manifest = dir.join(crate::manifest::Manifest::FILE_NAME);
            if let Ok(text) = std::fs::read_to_string(&manifest) {
                if let Some(Earlier::BelowFloor(row)) =
                    recognize_in(ledger, Subject::Manifest(&text))
                {
                    found.push((row, manifest));
                }
            }
            let lock = crate::manifest::LockFile::path_in(&dir);
            if let Ok(text) = lock.read_to_string() {
                if let Some(Earlier::BelowFloor(
                    row @ &Row {
                        route: Route::Bridge { .. },
                        ..
                    },
                )) = recognize_in(ledger, Subject::Lock(&text))
                {
                    found.push((row, PathBuf::from(lock.to_string())));
                }
            }
        }
    }
    found.extend(pre_flat::sites(ledger, views, primary, reach));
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
    let below = floor_sites(ledger, &views, primary, &Reach::Weave);
    if !below.is_empty() {
        return Err(floor_refusal(&below));
    }
    let mut had = Arm::ALL
        .iter()
        .any(|arm| !arm_sites(&views, primary, *arm, &Reach::Weave).is_empty());
    let mut unshut = 0;
    for arm in Arm::ALL {
        let ran = match waiting_on(&views, primary, arm) {
            Some(dep) => {
                for site in arm_sites(&views, primary, arm, &Reach::Weave) {
                    let place = crate::path_spelling::printed_path(site.place.as_str());
                    let why = format!("waiting on {}", dep.token());
                    withheld(arm, &place, &why, MIGRATE);
                }
                Ok(())
            }
            None => match arm {
                Arm::MarkerName => marker_name::migrate(&views, primary),
                Arm::IndexPath => index_path::migrate(&views, primary),
                Arm::MemberKeys => content::migrate(&views, primary),
                Arm::DiscardUnrecognized | Arm::GitaIntegration => Ok(()),
                Arm::LockDriver => lock_driver::migrate(&views, primary),
                Arm::DigestsFormat => {
                    if let Some(wrote) = digests_format::migrate(&views, primary) {
                        let views = crate::views::Views::new();
                        let (laid, left_open) = shut_out::lay_everywhere(&views, primary);
                        had |= wrote || laid;
                        unshut = left_open;
                    }
                    Ok(())
                }
                Arm::OpRecordSchema => {
                    let standing = op_record::name_standing(&views, primary);
                    if standing > 0 {
                        outln!(
                            "rwv doctor --migrate: {standing} operation(s) to end first, listed \
                             above. Until then nothing else is migrated anywhere in the weave; \
                             type it again after them"
                        );
                        return Ok(crate::check::Verdict::Fail);
                    }
                    Ok(())
                }
                Arm::StartingStateRefs => starting_state_refs::migrate(&views, primary),
                Arm::BranchRecords => branch_records::migrate(&views, primary),
                Arm::HistoryUnset => history_unset::migrate(&views, primary),
            },
        };
        if let Err(e) = ran {
            let left = arm_sites(&crate::views::Views::new(), primary, arm, &Reach::Weave);
            if left.is_empty() {
                return Err(e);
            }
            for site in left {
                let place = crate::path_spelling::printed_path(site.place.as_str());
                withheld(arm, &place, &format!("{e:#}"), &put_right(primary, &place));
            }
        }
    }
    let unnamed = marker_name::withhold_unnamed(&crate::views::Views::new(), primary);
    let remaining = scan_in(ledger, &crate::views::Views::new(), primary, &Reach::Weave).len()
        + unnamed
        + unshut;
    if remaining == 0 {
        if !had {
            outln!("rwv doctor --migrate: nothing from an earlier release to migrate");
        }
        return Ok(crate::check::Verdict::Pass);
    }
    outln!(
        "rwv doctor --migrate: {remaining} place(s) remain, listed above. Type it again once \
         they are settled"
    );
    if shut_out::nobody(&crate::views::Views::new(), primary) {
        outln!("Nothing was changed for rwv 0.28.4, which goes on working in this weave as before");
    }
    Ok(crate::check::Verdict::Fail)
}

const MIGRATE: &str = "rwv doctor --migrate";

/// What to do about a fault at `place` that only a person can mend.
fn put_right(primary: &Path, place: &Path) -> String {
    let own = crate::workspace::enclosing_weaves(place, crate::workspace::WeaveSearch::AbovePath)
        .next()
        .filter(|root| !crate::path_spelling::CanonicalPath::of(root).same_directory(primary));
    match own {
        None => format!("put that right, then {MIGRATE}"),
        Some(workweave) => format!(
            "put that right, then {MIGRATE}; or {}",
            moved_away(workweave)
        ),
    }
}

fn moved_away(workweave: &Path) -> String {
    let beside = workweave.parent().unwrap_or(workweave);
    format!(
        "move the folder {} out of {} first: a workweave that isn't there is left out, and is \
         migrated once it is back",
        workweave.display(),
        beside.display()
    )
}

/// The lines that end the operation of the VCS's own that stands in `dir`, and the
/// one that migrates it then.
fn after_the_operation(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    dir: &Path,
) -> String {
    use crate::vcs::Action::{CancelStopped, ContinueStopped};
    let stopped = views.checkout(vcs, dir).ok();
    let stopped = stopped.and_then(|seen| Some(seen.mid_operation()?.stopped()));
    let ends = stopped
        .into_iter()
        .flat_map(|kind| [ContinueStopped(kind), CancelStopped(kind)])
        .filter_map(|action| vcs.advice(&action))
        .map(|line| line.0.replace("<checkout>", &crate::workspace::quoted(dir)))
        .collect::<Vec<_>>();
    match ends.is_empty() {
        true => MIGRATE.to_owned(),
        false => format!("{}\n  then\n  {MIGRATE}", ends.join("\n  or\n  ")),
    }
}

/// A line saying `arm` left the site at `place` as it was, and the line that
/// clears why.
fn withheld(arm: Arm, place: &Path, why: &str, line: &str) {
    outln!(
        "[withheld] {}: {}: {why}\n  {line}",
        arm.token(),
        place.display()
    );
}

fn waiting_on(views: &crate::views::Views, primary: &Path, arm: Arm) -> Option<Arm> {
    let mut pending = arm.after().to_vec();
    let mut seen = Vec::new();
    while let Some(dep) = pending.pop() {
        if seen.contains(&dep) {
            continue;
        }
        seen.push(dep);
        if !arm_sites(views, primary, dep, &Reach::Weave).is_empty() {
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
         release to migrate it with: rwv {BRIDGE} carries every arm the floor has passed. \
         Where an operation of this release stands in the workspace whose project file holds \
         it, no earlier release runs there: the refusal names the edit that release's \
         migration makes, to make by hand, then the line marking the file resolved and the \
         operation's own `--continue`.\n"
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
         read until `rwv doctor --migrate` has migrated it. Every site in the part of the weave \
         the run reads is reported: a bare run reads the active project in the workspace it runs \
         in, `--all` the weave. Each sub-kind is an arm of \
         [the migration reference](./migrations.md); `below-floor` is state older than any \
         arm migrates.\n\n**What to do:** run `rwv doctor --migrate`. It runs from the \
         primary or from inside any workweave, and `rwv doctor --fix` never runs it. A place \
         it cannot migrate by itself it prints as `[withheld]` or `[choice]` with the line \
         that settles it, or what to put right: do that, then run `--migrate` again. Among the \
         lines are the adoption of a `marker-name` marker no index records, the discard of an \
         `op-record-schema` record or lease, which everything else waits for, and the `branch set-history` value of \
         `history-unset`. `{BELOW_FLOOR}` is refused by `--migrate`, which writes nothing \
         while it stands: run the bridge line the finding names with that release first.\n{sub_kinds}\n\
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
        by_hand: None,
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

    fn edges(arm: Arm) -> Vec<Arm> {
        arm.after().iter().chain(arm.needs()).copied().collect()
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
    fn after_and_needs_together_are_acyclic() {
        fn reaches(from: Arm, target: Arm, seen: &mut Vec<Arm>) -> bool {
            edges(from).iter().any(|dep| {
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
    fn the_run_order_lists_every_arm_after_the_arms_it_waits_on() {
        for (at, arm) in Arm::ALL.iter().enumerate() {
            for dep in edges(*arm) {
                let before = Arm::ALL.iter().position(|held| *held == dep).unwrap();
                assert!(before < at, "{} runs before {}", arm.token(), dep.token());
            }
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
    fn a_lock_entry_pinned_by_name_is_below_the_floor_and_bridged_by_the_last_reader() {
        let id = "a".repeat(40);
        let lock = |version: &str| {
            format!(
                r#"{{"repositories":{{"a":{{"type":"git","url":"u","version":"{version}"}},"b":{{"type":"git","url":"u","version":"{id}"}}}}}}"#
            )
        };
        assert!(crate::manifest::LockFile::from_json_str(&lock(&id)).is_ok());
        assert!(matches!(
            recognize(Subject::Lock(&lock("v1.0"))),
            Some(Earlier::BelowFloor(row)) if matches!(row.route, Route::Bridge { release, .. } if release == BRIDGE)
        ));
        assert!(recognize(Subject::Lock(&lock(&id))).is_none());
        let damaged = lock("v1.0").replace(r#""url":"u","#, "");
        assert!(recognize(Subject::Lock(&damaged)).is_none());
    }

    #[test]
    fn every_bridge_line_is_printed_with_the_checkout_and_project_of_its_state() {
        let tmp = crate::tempdir().unwrap();
        let checkout = tmp.path().join("weave/projects/app");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::write(checkout.join("rwv.toml"), "").unwrap();
        let checkout = checkout.as_path();
        for row in LEDGER {
            let Route::Bridge { line, .. } = row.route else {
                continue;
            };
            let expected = line
                .replace("<checkout>", &crate::workspace::quoted(checkout))
                .replace("<project>", "app");
            assert!(!expected.contains('<'), "{} leaves {expected}", row.name);
            for place in [
                checkout.to_path_buf(),
                checkout.join("rwv.toml"),
                checkout.join("rwv.lock"),
            ] {
                let refusal = format!("{:#}", floor_refusal(&[(row, place.clone())]));
                assert!(
                    refusal.contains(&format!("\n    {expected}\n")),
                    "{refusal}"
                );
                let finding = Unmigrated::at(Earlier::BelowFloor(row), &place, Standing::ToDo);
                assert!(
                    finding.description().contains(&format!("`{expected}`")),
                    "{}",
                    finding.description()
                );
            }
        }
        assert!(
            LEDGER.iter().any(|row| matches!(
                row.route,
                Route::Bridge { line, .. } if line.contains("<checkout>")
            )),
            "no ledger row's bridge names a checkout"
        );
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

    #[test]
    fn a_file_below_a_two_part_projects_floor_names_its_checkout() {
        let tmp = crate::tempdir().unwrap();
        let primary = tmp.path().join("weave");
        std::fs::create_dir_all(&primary).unwrap();
        let project = primary.join("projects/team/app");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("rwv.toml"), "").unwrap();

        let at = ProjectCheckout::holding(&project.join(".rwv-workweave-index")).unwrap();

        assert_eq!(at.project.as_str(), "team/app");
        assert_eq!(at.dir, project);
    }
}
