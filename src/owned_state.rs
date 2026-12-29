//! The attested-generation ledger for fully-owned generated files.
//!
//! One state file records what rwv last accepted for each generated file it
//! does not author byte-for-byte. Every entry is written at the moment of
//! acceptance and read by a verify pass that may not write: a caller that
//! stamps at any other moment attests a generation rwv never accepted, and
//! the ledger then reads as freshness for as long as the inputs sit still.
//!
//! rwv cannot recompute an ecosystem lockfile's content: `cargo
//! generate-lockfile` (and `uv sync`, `npm install`, ...) own the generation
//! and their output depends on registry state, so regeneration-compare is
//! impossible in a read-only verify pass. Instead, the intent-side hook that
//! accepts a generation stamps a SHA-256 of the accepted bytes into a small
//! rwv-owned state file; `verify()` compares the current on-disk bytes
//! against the recorded digest. A mismatch means the file changed since rwv
//! last accepted it — a purely structural signal (no wall-clock, no
//! registry access).
//!
//! State file: `.rwv-owned-digests` in the directory the caller names (the
//! `.rwv-active` / `.rwv-op` naming family). Format: a JSON object whose
//! `generated` map takes each filename to its [`LedgerEntry`], and whose
//! `surfaced-links` list names the weave-root links rwv surfaced into this
//! project directory and has not taken away. A file that does not parse
//! refuses every reader that decides from it: without it, an edit to a
//! generated file cannot be told from rwv's own generation. `rwv materialize`
//! and `rwv activate` replace it with an empty record, saying so, before they
//! read it.
//!
//! The directory every helper here wants is `output_dir`, and no signature
//! can say so: generated files live in the project dir and are SURFACED at
//! the weave root via symlinks, for the ACTIVE project alone. A caller that
//! named the weave root would key the ledger by whichever project happens to
//! be active. [`crate::integration::IntegrationContextBase::new`] derives
//! `output_dir` rather than accepting one, which is what leaves callers with
//! nothing else to name.
//!
//! cargo-workspace is the first consumer; uv/npm/pnpm lockfiles have the
//! identical story and can port by calling the same three helpers.

use crate::manifest::{LockFile, Manifest, ProjectName, RepoPath};
use crate::path_spelling::{weave_relative, wire_path, CanonicalPath};
use crate::plan::snapshot::{Asked, Seen};
use crate::plan::FileAt;
use crate::refusal::RefusalKind;
use crate::state_file::{StateFile, StatePath};
use crate::vcs::CommitId;
use crate::whose::parts::ProjectFiles;
use crate::workspace::WorkspaceSession;
use crate::workweave_index;
use anyhow::Context;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// File name of the rwv-owned digest state file, written in the same
/// directory as the generated files it records.
///
/// `tests/` cannot see this constant — it is a separate, external crate —
/// and spells the name as the literal `".rwv-owned-digests"` instead.
pub(crate) const OWNED_DIGESTS_FILE: &str = ".rwv-owned-digests";

/// File name of the claim one rwv holds across a ledger read-modify-write, so
/// a second rwv cannot publish a snapshot it took before the first landed.
pub(crate) const OWNED_DIGESTS_CLAIM_FILE: &str = ".rwv-owned-digests.lock";

/// What no commit of the project is to take in.
pub(crate) const LEDGER_FILES: [&str; 2] = [OWNED_DIGESTS_FILE, OWNED_DIGESTS_CLAIM_FILE];

/// Outcome of comparing on-disk content against the recorded digest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnedDigestCheck {
    /// No digest recorded for this file: the ledger is absent, or it is
    /// present and holds no entry for this name. Both are legitimate — a fresh
    /// or pre-upgrade workspace, or a file this weave has never stamped — so
    /// the axis is skipped silently, never errored.
    ///
    /// An unreadable ledger also reaches here, because from one file's point
    /// of view there is indeed no digest to compare against. It is not a
    /// legitimate state, and it is reported on its own channel rather than
    /// through this variant — a ledger nobody can parse cannot say which files
    /// it tracked, so there is no per-file finding to raise.
    NotRecorded,
    /// On-disk content matches the last rwv-accepted generation.
    Matches,
    /// On-disk content differs from the last rwv-accepted generation.
    Differs,
}

/// SHA-256 of `content`, in the `"sha256:<hex>"` self-describing form the
/// state file records. Text is hashed with its line endings as LF, so a
/// checkout under `core.autocrlf=true` holding the generation with CRLF
/// matches it.
pub(crate) fn owned_digest(mut content: &[u8]) -> String {
    let digests = digests_of(&mut content);
    digests.expect("memory always reads").0
}

/// [`owned_digest`] of all `content` holds, read piece by piece, and the same
/// of the very bytes, their line endings as they stand.
pub(crate) fn digests_of(content: &mut dyn Read) -> std::io::Result<(String, String)> {
    use sha2::{Digest, Sha256};
    let (mut as_text, mut exact) = (Sha256::new(), Sha256::new());
    let mut is_text = true;
    let mut piece = vec![0; 64 * 1024];
    // What of the piece waits for the next: a character cut in two, or a CR.
    let mut waiting = 0;
    loop {
        let read = match content.read(&mut piece[waiting..]) {
            Ok(read) => read,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let filled = waiting + read;
        exact.update(&piece[waiting..filled]);
        if is_text {
            let text = match std::str::from_utf8(&piece[..filled]) {
                Ok(text) => text,
                Err(e) if e.error_len().is_none() && read > 0 => {
                    let whole = &piece[..e.valid_up_to()];
                    std::str::from_utf8(whole).expect("it was found valid up to there")
                }
                Err(_) => {
                    is_text = false;
                    ""
                }
            };
            let text = match read {
                0 => text,
                _ => text.strip_suffix('\r').unwrap_or(text),
            };
            as_text.update(text.replace("\r\n", "\n").as_bytes());
            let hashed = text.len();
            piece.copy_within(hashed..filled, 0);
            waiting = filled - hashed;
        }
        if !is_text {
            waiting = 0;
        }
        if read == 0 {
            break;
        }
    }
    let spelled = |hasher: Sha256| {
        let mut hex = "sha256:".to_owned();
        for b in hasher.finalize() {
            use std::fmt::Write;
            let _ = write!(hex, "{b:02x}");
        }
        hex
    };
    let exact = spelled(exact);
    Ok(match is_text {
        true => (spelled(as_text), exact),
        false => (exact.clone(), exact),
    })
}

/// One ledger entry: the digest of the content rwv accepted, and — when rwv
/// generated it rather than adopted it — the digests of the inputs that
/// generation read.
///
/// Untagged, so the pre-amendment spelling (a bare digest string) still parses.
/// Such an entry says what was accepted and nothing about what produced it,
/// which is why it can only ever read as stale: an unknown provenance is not
/// evidence of a current one. The next generation rewrites it in the attested
/// shape, so the condition heals itself.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub enum LedgerEntry {
    /// The accepted content's digest, with no record of its inputs.
    Adopted(String),
    /// The accepted content's digest and the inputs generation read, as
    /// workspace-relative path to digest.
    Generated {
        digest: String,
        inputs: BTreeMap<String, String>,
    },
}

impl LedgerEntry {
    /// The digest of the content rwv accepted.
    pub fn digest(&self) -> &str {
        match self {
            Self::Adopted(digest) | Self::Generated { digest, .. } => digest,
        }
    }

    /// The inputs generation read, or `None` when the entry does not record
    /// them.
    pub fn inputs(&self) -> Option<&BTreeMap<String, String>> {
        match self {
            Self::Adopted(_) => None,
            Self::Generated { inputs, .. } => Some(inputs),
        }
    }
}

/// The ledger entries of `state_dir`: empty when no ledger is there, and a
/// refusal naming the rebuild when one is there and does not read.
fn read_owned_digests(state_dir: &Path) -> anyhow::Result<BTreeMap<String, LedgerEntry>> {
    Ok(read_ledger(state_dir)?.generated)
}

/// What rwv accepted of the generated files in `project_dir`.
pub(crate) fn generated_in(project_dir: &Path) -> anyhow::Result<BTreeMap<String, LedgerEntry>> {
    read_owned_digests(project_dir)
}

/// The whole ledger of `state_dir`, as [`read_owned_digests`] reads it.
///
/// A ledger that does not read refuses rather than reading as empty: every
/// caller decides from it what rwv vouches for, and an empty answer would let
/// an operator's edit to a generated file read as rwv's own, or be overwritten
/// as unattested.
fn read_ledger(state_dir: &Path) -> anyhow::Result<Ledger> {
    parse_ledger(state_dir).map_err(|fault| unreadable_refusal(state_dir, &fault))
}

/// Why a ledger that is there did not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerFault {
    pub cause: String,
    /// An earlier release wrote it: the registry names what migrates it.
    pub earlier: Option<crate::migrate::Earlier>,
    /// It names a field or a value this rwv does not know: a newer rwv wrote
    /// it, and rebuilding it would discard what that rwv recorded.
    pub newer: bool,
}

impl std::fmt::Display for LedgerFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.cause)
    }
}

fn parse_ledger(state_dir: &Path) -> Result<Ledger, LedgerFault> {
    let malformed = |cause: String| LedgerFault {
        cause,
        earlier: None,
        newer: false,
    };
    match ledger_path(state_dir).read_to_string() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Ledger::default()),
        Err(e) => Err(malformed(format!("read failed: {e:#}"))),
        Ok(text) => crate::known_schema::from_json::<Ledger>(&text).map_err(|unread| {
            if let Some(earlier) = crate::migrate::recognize(crate::migrate::Subject::Ledger(&text))
            {
                return LedgerFault {
                    cause: unread.cause().to_string(),
                    earlier: Some(earlier),
                    newer: false,
                };
            }
            match unread {
                crate::known_schema::Unread::Newer(cause) if Ledger::holds_a_field_of(&text) => {
                    LedgerFault {
                        cause,
                        earlier: None,
                        newer: true,
                    }
                }
                unread => malformed(format!("parse failed: {}", unread.cause())),
            }
        }),
    }
}

/// Refuse, before anything is written, a verb that will read `state_dir`'s
/// ledger part way through.
pub fn require_readable_ledger(state_dir: &Path) -> anyhow::Result<()> {
    read_ledger(state_dir).map(drop)
}

/// Refuse, before a verb writes the project at `state_dir`, a ledger an
/// earlier or a newer rwv wrote. One that is damaged goes through: the verbs
/// that decide nothing from it leave it as it is.
pub(crate) fn refuse_other_release(state_dir: &Path) -> anyhow::Result<()> {
    match unreadable_ledger(state_dir) {
        Some(fault) if fault.earlier.is_some() || fault.newer => {
            Err(unreadable_refusal(state_dir, &fault))
        }
        _ => Ok(()),
    }
}

/// The refusal every reader of an unreadable ledger at `state_dir` gives.
pub fn unreadable_refusal(state_dir: &Path, fault: &LedgerFault) -> anyhow::Error {
    if let Some(earlier) = fault.earlier {
        return earlier.refusal(&ledger_path(state_dir).reported());
    }
    if fault.newer {
        return crate::refusal::refusing(
            RefusalKind::UnreadableOwnedState,
            anyhow::Error::new(crate::known_schema::WrittenByNewer {
                file: format!(
                    "{}, rwv's record of the generated files it accepted,",
                    ledger_path(state_dir)
                ),
                cause: fault.cause.clone(),
            }),
        );
    }
    crate::refusal::refusal(
        RefusalKind::UnreadableOwnedState,
        format!(
            "{path}: rwv's record of the generated files it accepted here does not \
             parse ({fault}), so rwv cannot tell which of them were edited since it \
             generated them. `rwv materialize` rebuilds it, run in the workspace that \
             presents project `{project}`; where another project is presented, \
             `rwv activate {project}` rebuilds it as it presents `{project}`",
            path = ledger_path(state_dir),
            project = state_dir
                .file_name()
                .map(|name| name.to_string_lossy())
                .unwrap_or_default(),
        ),
    )
}

/// What one directory's ledger holds.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    /// Each fully-owned generated file rwv accepted, by name.
    #[serde(default)]
    generated: BTreeMap<String, LedgerEntry>,
    /// The weave-root links rwv surfaced into this directory and has not
    /// removed, by weave-relative name.
    #[serde(default, rename = "surfaced-links")]
    surfaced_links: BTreeSet<String>,
    #[serde(rename = "last-wrote")]
    last_wrote: OwnTexts,
}

/// What rwv or a tool it ran last wrote of the project's files, by digest. A
/// text that isn't in it is not known to be rwv's.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OwnTexts {
    /// Files written whole, by their path in the project.
    #[serde(default)]
    pub(crate) files: BTreeMap<String, String>,
    /// The part each integration has of a file a person edits too; none where
    /// it was there when a ledger that didn't read was made anew.
    #[serde(default)]
    pub(crate) regions: BTreeMap<String, BTreeMap<String, Option<String>>>,
    #[serde(default)]
    pub(crate) pins: BTreeMap<RepoPath, PinWritten>,
    /// What was copied into a workweave, by its path from the root.
    #[serde(default)]
    pub(crate) copies: BTreeMap<String, String>,
}

/// A pin as a verb last set it here, and the committed one it stood beside.
/// Once another one is committed, the same pin is somebody's going back to it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PinWritten {
    pub(crate) pin: CommitId,
    pub(crate) over: Option<CommitId>,
    #[serde(default, rename = "set-by", skip_serializing_if = "PinSetBy::is_rwv")]
    pub(crate) set_by: PinSetBy,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum PinSetBy {
    /// From where the member stood.
    #[default]
    Rwv,
    /// A person named it, and it wasn't where the member stood.
    Person,
    /// It was there when a ledger that didn't read was made anew.
    Unknown,
}

impl PinSetBy {
    fn is_rwv(&self) -> bool {
        *self == Self::Rwv
    }
}

impl Ledger {
    /// Whether `text` is an object naming a field this ledger has. Every
    /// ledger since this shape writes `generated`; a flat map of file names
    /// names none, and is no newer rwv's.
    fn holds_a_field_of(text: &str) -> bool {
        let fields = crate::integration::settings_struct_keys::<Ledger>();
        serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(text)
            .is_ok_and(|held| held.keys().any(|key| fields.contains(&key.as_str())))
    }
}

/// Where `dir`'s ledger lives.
pub fn ledger_path(dir: &Path) -> StatePath {
    StateFile::OwnedDigests.in_dir(dir)
}

fn claim_path(dir: &Path) -> StatePath {
    StateFile::OwnedDigestsClaim.in_dir(dir)
}

/// Why `dir`'s ledger cannot be read as a ledger, when a file is there but is
/// not one.
///
/// Absence is not a failure — a fresh or pre-upgrade weave has no ledger, and
/// a file this weave never stamped has no entry. Both are legitimate and stay
/// silent. Bytes that are present and are not a ledger are neither: something
/// wrote over it, or a write was cut short, and every axis reading it is
/// answering from an empty map while reporting nothing.
///
/// A read error other than absence is reported here too. It is the same
/// situation for the axes downstream: the file's content did not reach them.
pub fn unreadable_ledger(dir: &Path) -> Option<LedgerFault> {
    parse_ledger(dir).err()
}

/// An exclusive claim on one directory's ledger, released when it drops.
///
/// Atomic publication settles what a reader sees; it does nothing for what a
/// writer loses. Two rwv processes that each read the ledger, insert their own
/// entry and publish the whole map leave only the later one's entry behind,
/// and the earlier stamp is gone with no error anywhere. The lock on
/// the claim file is the exclusion: exactly one caller holds it, and the loser
/// waits for it to go rather than proceeding.
///
/// A crash between acquisition and release leaves a file that the next
/// claimant takes over: the claim is a lock the kernel drops with the process.
///
/// Whoever takes both takes this claim before the writer's own, and nothing that
/// holds the writer's asks for this one.
#[derive(Debug)]
pub struct LedgerClaim {
    dir: std::path::PathBuf,
    file: crate::durable_file::ClaimFile,
}

impl LedgerClaim {
    /// Run `edit` holding `dir`'s ledger claim, waiting up to
    /// `crate::durable_file::CLAIM_WAIT` for a peer holding it, then refusing
    /// with the path to remove.
    ///
    /// The claim is released before this returns, and a release that fails is
    /// an error naming the file left behind, whatever `edit` returned.
    pub fn hold<T>(dir: &Path, edit: impl FnOnce(&Self) -> anyhow::Result<T>) -> anyhow::Result<T> {
        let claim = Self::acquire(dir)?;
        let outcome = edit(&claim);
        let released = claim.file.release().with_context(|| {
            format!(
                "failed to remove the claim on the owned-digest ledger of {dir} at {claim}; \
                 the next stamp there takes it over once this process has ended",
                dir = dir.display(),
                claim = claim_path(dir),
            )
        });
        crate::durable_file::after_release(outcome, released)
    }

    pub(crate) fn acquire(dir: &Path) -> anyhow::Result<Self> {
        let path = claim_path(dir);
        match path.claim() {
            Ok(file) => Ok(Self {
                dir: dir.to_path_buf(),
                file,
            }),
            Err(crate::durable_file::ClaimError::Held(held_by)) => {
                crate::refuse!(
                    RefusalKind::StateClaimHeld,
                    "another rwv still holds the owned-digest ledger of {dir} \
                     ({held_by}). {advice}",
                    dir = dir.display(),
                    advice = crate::durable_file::held_advice(&path.reported()),
                );
            }
            Err(crate::durable_file::ClaimError::Refused(e)) => Err(e),
            Err(crate::durable_file::ClaimError::Io(e)) => {
                Err(anyhow::Error::new(e).context(format!(
                    "failed to claim the owned-digest ledger of {}",
                    dir.display()
                )))
            }
        }
    }
}

/// Read the ledger of the directory `claim` covers, for a read-modify-write.
///
/// ```no_run
/// use repoweave::owned_state::{read_owned_digests_for_edit, LedgerClaim};
/// use std::path::Path;
/// let _entries = LedgerClaim::hold(Path::new("/ws/projects/p"), |claim| {
///     Ok(read_owned_digests_for_edit(claim))
/// });
/// ```
///
/// ```compile_fail
/// use repoweave::owned_state::read_owned_digests_for_edit;
/// use std::path::Path;
/// let _entries = read_owned_digests_for_edit(Path::new("/ws/projects/p"));
/// ```
///
/// ```compile_fail
/// use repoweave::owned_state::{read_owned_digests_for_edit, LedgerClaim};
/// use std::path::PathBuf;
/// let forged = LedgerClaim { dir: PathBuf::from("/ws/projects/p") };
/// let _entries = read_owned_digests_for_edit(&forged);
/// ```
pub fn read_owned_digests_for_edit(
    claim: &LedgerClaim,
) -> anyhow::Result<BTreeMap<String, LedgerEntry>> {
    read_owned_digests(claim.dir.as_path())
}

fn unreadable_ledger_for_edit(claim: &LedgerClaim) -> Option<LedgerFault> {
    unreadable_ledger(claim.dir.as_path())
}

/// Whether a ledger edit changed the map, and so whether the whole-file write
/// happens at all.
enum LedgerEdit {
    Changed,
    Unchanged,
}

/// Read `dir`'s ledger, apply `edit`, publish the result — the whole sequence
/// under one [`LedgerClaim`], which is what makes it a read-modify-write
/// rather than three steps a peer can interleave with. `edit` returning `Err`
/// aborts before the write; [`LedgerEdit::Unchanged`] is for a no-op edit, not
/// a way to abort one.
fn edit_owned_digests(
    dir: &Path,
    edit: impl FnOnce(&mut BTreeMap<String, LedgerEntry>) -> anyhow::Result<LedgerEdit>,
) -> anyhow::Result<()> {
    LedgerClaim::hold(dir, |claim| {
        let mut ledger = read_ledger(claim.dir.as_path())?;
        match edit(&mut ledger.generated)? {
            LedgerEdit::Changed => write_owned_digests(claim, &ledger),
            LedgerEdit::Unchanged => Ok(()),
        }
    })
}

/// The weave-root links `dir`'s ledger records rwv surfaced into `dir`.
pub fn surfaced_links(dir: &Path) -> anyhow::Result<BTreeSet<String>> {
    Ok(read_ledger(dir)?.surfaced_links)
}

/// `dir`'s ledger as a place that a plan can ask for.
pub(crate) fn ledger_at(dir: &Path) -> FileAt {
    let ledger = ledger_path(dir).only_rwv_writes();
    FileAt::Own(ledger.expect("nobody but rwv writes the ledger"))
}

/// `dir`'s ledger for a plan that is made from it: it was asked for before.
fn read_ledger_asked(asked: &Asked, dir: &Path) -> anyhow::Result<Ledger> {
    match asked.place(&ledger_at(dir)) {
        Seen::NotYet => Ok(Ledger::default()),
        Seen::Is(_) | Seen::Cannot(_) => read_ledger(dir),
    }
}

/// [`surfaced_links`] for a plan that is made from them.
///
/// ```no_run
/// use repoweave::owned_state::surfaced_links_asked;
/// use repoweave::plan::snapshot::Snapshot;
/// use std::path::Path;
/// fn judges(asking: &Snapshot<'_>, dir: &Path) {
///     let _links = asking.judged(&|asked| surfaced_links_asked(asked, dir));
/// }
/// ```
///
/// Nothing is judged before it was asked for:
///
/// ```compile_fail
/// use repoweave::owned_state::surfaced_links_asked;
/// use repoweave::plan::snapshot::Snapshot;
/// use std::path::Path;
/// fn judges(asking: &Snapshot<'_>, dir: &Path) {
///     let _links = surfaced_links_asked(asking, dir);
/// }
/// ```
///
/// And nobody but the snapshot says what was:
///
/// ```compile_fail
/// use repoweave::owned_state::surfaced_links_asked;
/// use repoweave::plan::snapshot::Asked;
/// use std::path::Path;
/// fn judges(dir: &Path) {
///     let forged = Asked { relied: Vec::new(), lacks: Default::default() };
///     let _links = surfaced_links_asked(&forged, dir);
/// }
/// ```
pub fn surfaced_links_asked(asked: &Asked, dir: &Path) -> anyhow::Result<BTreeSet<String>> {
    Ok(read_ledger_asked(asked, dir)?.surfaced_links)
}

/// Record `links` as the weave-root links rwv holds surfaced into `dir`,
/// replacing what the ledger recorded. Writes nothing when that is already
/// the record, so a directory rwv never surfaced into gains no ledger. A
/// ledger that does not read refuses: `reset_unreadable_ledger` is the one
/// writer that replaces those bytes, and it says so.
pub fn record_surfaced_links(dir: &Path, links: BTreeSet<String>) -> anyhow::Result<()> {
    if read_ledger(dir)?.surfaced_links == links {
        return Ok(());
    }
    LedgerClaim::hold(dir, |claim| {
        let mut ledger = read_ledger(claim.dir.as_path())?;
        if ledger.surfaced_links == links {
            return Ok(());
        }
        ledger.surfaced_links = links;
        write_owned_digests(claim, &ledger)
    })
}

/// What rwv last wrote in the project directory `dir`.
pub(crate) fn own_texts(dir: &Path) -> anyhow::Result<OwnTexts> {
    Ok(read_ledger(dir)?.last_wrote)
}

/// [`own_texts`] for a plan that is made from them.
pub(crate) fn own_texts_asked(asked: &Asked, dir: &Path) -> anyhow::Result<OwnTexts> {
    Ok(read_ledger_asked(asked, dir)?.last_wrote)
}

pub(crate) fn edit_own_texts(dir: &Path, edit: impl FnOnce(&mut OwnTexts)) -> anyhow::Result<()> {
    LedgerClaim::hold(dir, |claim| {
        let mut ledger = read_ledger(claim.dir.as_path())?;
        let before = ledger.last_wrote.clone();
        edit(&mut ledger.last_wrote);
        match ledger.last_wrote == before {
            true => Ok(()),
            false => write_owned_digests(claim, &ledger),
        }
    })
}

/// A tool's file, as a plan notes it once rwv has run the tool.
#[derive(Debug, Clone)]
pub(crate) struct Generation {
    pub(crate) digest: String,
    pub(crate) inputs: BTreeMap<String, String>,
    /// Or only where the ledger has them of the one before.
    pub(crate) notes_inputs: bool,
}

/// `dir`'s ledger once `edit` has noted what rwv last wrote, each of `generated`
/// is noted or, for `None`, no more, and the links are those in `surfaced`, where
/// that is any other; `None` where nothing changes.
pub(crate) fn ledger_to_be(
    asked: &Asked,
    dir: &Path,
    edit: impl FnOnce(&mut OwnTexts),
    generated: BTreeMap<String, Option<Generation>>,
    surfaced: Option<BTreeSet<String>>,
) -> anyhow::Result<Option<Vec<u8>>> {
    let mut ledger = read_ledger_asked(asked, dir)?;
    let before = ledger.clone();
    edit(&mut ledger.last_wrote);
    for (file, made) in generated {
        let had = ledger.generated.remove(&file);
        if let Some(made) = made.filter(|made| made.notes_inputs || had.is_some()) {
            let Generation { digest, inputs, .. } = made;
            let entry = LedgerEntry::Generated { digest, inputs };
            ledger.generated.insert(file, entry);
        }
    }
    ledger.surfaced_links = surfaced.unwrap_or(ledger.surfaced_links);
    if before == ledger {
        return Ok(None);
    }
    text_of(&ledger, dir).map(Some)
}

fn text_of(ledger: &Ledger, dir: &Path) -> anyhow::Result<Vec<u8>> {
    let json = serde_json::to_string_pretty(ledger).with_context(|| {
        let path = ledger_path(dir);
        format!("serializing owned-digest state for {path}")
    })?;
    Ok(json.into_bytes())
}

/// Write `dir`'s ledger as `text`, what an earlier rwv wrote there, made whole
/// with `own`. Nothing is written, and `false` said, where it no longer holds
/// that text.
pub(crate) fn complete_ledger(
    dir: &Path,
    project: &ProjectName,
    workspace_root: &Path,
    text: Option<&str>,
    own: OwnTexts,
) -> anyhow::Result<bool> {
    let mut ledger = text.and_then(ledger_of_earlier).unwrap_or_default();
    ledger.last_wrote = own;
    for (generated, entry) in &mut ledger.generated {
        if let LedgerEntry::Generated { inputs, .. } = entry {
            let now = generation_inputs(dir, project, workspace_root, generated);
            respell_unmoved(inputs, now, dir, project);
        }
    }
    LedgerClaim::hold(dir, |claim| {
        if ledger_path(dir).read_to_string().ok().as_deref() != text {
            return Ok(false);
        }
        crate::test_pause::point("migrate:digests-format:ledger");
        write_owned_digests(claim, &ledger)?;
        Ok(true)
    })
}

/// Take the digest `now` has for the manifest and the lock, where `inputs` has
/// the one an earlier rwv recorded, of the whole file, and that file is still
/// the same. One that has moved keeps the old digest, which no reading matches.
fn respell_unmoved(
    inputs: &mut BTreeMap<String, String>,
    mut now: BTreeMap<String, String>,
    dir: &Path,
    project: &ProjectName,
) {
    let project_rel = crate::workspace::project_rel_path(project);
    for name in [Manifest::FILE_NAME, LockFile::FILE_NAME] {
        let key = format!("{project_rel}/{name}");
        let whole = std::fs::read(dir.join(name)).map(|text| owned_digest(&text));
        if whole.is_ok_and(|whole| inputs.get(&key) == Some(&whole)) {
            inputs.remove(&key);
            inputs.extend(now.remove_entry(&key));
        }
    }
}

/// The ledger an earlier rwv wrote, which recorded only the generated files it
/// accepted: by their names alone at first, then with the links it surfaced.
fn ledger_of_earlier(text: &str) -> Option<Ledger> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct WithLinks {
        #[serde(default)]
        generated: BTreeMap<String, LedgerEntry>,
        #[serde(default, rename = "surfaced-links")]
        surfaced_links: BTreeSet<String>,
    }
    let with_links = match serde_json::from_str::<WithLinks>(text) {
        Ok(read) => read,
        Err(_) => WithLinks {
            generated: serde_json::from_str(text).ok()?,
            surfaced_links: BTreeSet::new(),
        },
    };
    Some(Ledger {
        generated: with_links.generated,
        surfaced_links: with_links.surfaced_links,
        last_wrote: OwnTexts::default(),
    })
}

/// The digests of the generated files that a ledger an earlier rwv wrote
/// holds; `None` where `text` is none.
pub(crate) fn accepted_by_earlier(text: &str) -> Option<BTreeMap<String, String>> {
    let generated = ledger_of_earlier(text)?.generated.into_iter();
    Some(
        generated
            .map(|(name, entry)| (name, entry.digest().to_owned()))
            .collect(),
    )
}

/// [`edit_own_texts`] for a verb that decides nothing from the ledger: one that
/// doesn't parse is left to the verbs that make it again.
fn edit_own_texts_where_it_reads(
    dir: &Path,
    edit: impl FnOnce(&mut OwnTexts),
) -> anyhow::Result<()> {
    match unreadable_ledger(dir) {
        Some(fault) if fault.earlier.is_none() && !fault.newer => Ok(()),
        _ => edit_own_texts(dir, edit),
    }
}

/// Record that rwv wrote `text`, which is `lock`, over `before` as `dir`'s lock.
pub(crate) fn wrote_lock(
    dir: &Path,
    text: &str,
    lock: &LockFile,
    before: Option<&LockFile>,
    committed: Option<&LockFile>,
) -> anyhow::Result<()> {
    edit_own_texts_where_it_reads(dir, |own| {
        own.notes_lock(text.as_bytes(), lock, before, committed);
    })
}

impl OwnTexts {
    /// Note `text`, which is `lock`, as written by rwv over `before`: the pins that
    /// differ are its own, unless a verb says more of one.
    pub(crate) fn notes_lock(
        &mut self,
        text: &[u8],
        lock: &LockFile,
        before: Option<&LockFile>,
        committed: Option<&LockFile>,
    ) {
        let pin_in = |lock: Option<&LockFile>, member: &RepoPath| {
            lock.and_then(|lock| lock.get_entry(member))
                .map(|entry| entry.version.clone())
        };
        let digest = owned_digest(text);
        self.files.insert(LockFile::FILE_NAME.to_owned(), digest);
        self.pins
            .retain(|member, noted| pin_in(Some(lock), member).as_ref() == Some(&noted.pin));
        for (member, entry) in lock.iter_entries() {
            let (pin, over) = (entry.version.clone(), pin_in(committed, member));
            if over.as_ref() == Some(&pin) || pin_in(before, member).as_ref() == Some(&pin) {
                continue;
            }
            let set_by = PinSetBy::Rwv;
            let noted = PinWritten { pin, over, set_by };
            self.pins.insert(member.clone(), noted);
        }
    }
}

/// Record how the pin of `member` in `dir`'s lock was set.
pub(crate) fn note_pin(dir: &Path, member: &RepoPath, noted: PinWritten) -> anyhow::Result<()> {
    edit_own_texts_where_it_reads(dir, |own| {
        own.pins.insert(member.clone(), noted);
    })
}

/// Write `entries` as the ledger of the directory `claim` covers, and keep the
/// machine-local file out of VCS. Every writer goes through here so the
/// on-disk shape has one author, and the claim parameter is why no writer can
/// reach it without holding the exclusion.
fn write_owned_digests(claim: &LedgerClaim, ledger: &Ledger) -> anyhow::Result<()> {
    let dir = claim.dir.as_path();
    let path = ledger_path(dir);
    path.publish(&text_of(ledger, dir)?)
        .with_context(|| format!("writing owned-digest state {path}"))?;
    // Best effort — an ignore failure must never fail the stamp itself. Under
    // the claim, so two rwv processes cannot each append one name and publish
    // an ignore surface missing the other's.
    for name in LEDGER_FILES {
        let _ = workweave_index::ensure_ignored_in_dir(dir, name);
    }
    Ok(())
}

/// Record `content`'s digest for `file_name` in `dir`'s state file, creating
/// it if needed and preserving other files' entries.
///
/// Call this at the moment rwv ACCEPTS a generation — the end of the
/// activation hook that ran the ecosystem generator. The stamp is what makes
/// [`check_owned_digest`]'s mismatch axis meaningful: "differs from the last
/// rwv-accepted generation".
///
/// An existing state file that does not parse refuses, as every reader does.
pub fn stamp_owned_digest(dir: &Path, file_name: &str, content: &[u8]) -> anyhow::Result<()> {
    edit_owned_digests(dir, |entries| {
        entries.insert(
            file_name.to_string(),
            LedgerEntry::Adopted(owned_digest(content)),
        );
        Ok(LedgerEdit::Changed)
    })
}

/// Record `content` as the generation rwv produced from `inputs`, with their
/// digests — or refuse, when one of them moved between
/// [`ObservedInputs::observe`] and here.
///
/// The distinction from [`stamp_owned_digest`] is not bookkeeping detail. That
/// one accepts bytes; this one attests a derivation. Recording inputs beside
/// bytes rwv did not derive would claim a provenance that does not exist, and
/// the claim would then read as freshness for as long as those inputs sat
/// still.
///
/// Refusing writes nothing: the generated file stays as the generator left it,
/// and a generation nobody recorded is what [`stale_generations`] reports until
/// a rerun earns the record — where a stamp taken across the disagreement would
/// be silent forever.
pub fn stamp_owned_generation(content: &[u8], inputs: ObservedInputs) -> anyhow::Result<()> {
    let (at_record, moved) = inputs.reread();
    let (dir, file_name) = (&inputs.project_dir, &inputs.generated);
    if !moved.is_empty() {
        let listed = moved
            .iter()
            .map(|path| format!("\n  {path}"))
            .collect::<String>();
        crate::refuse!(
            RefusalKind::DerivationInputsMoved,
            "refusing to record {} as generated: {} input(s) it was derived \
             from changed while it was being generated, so the record would \
             attest a derivation that did not happen:{listed}\n\
             Nothing was recorded. Re-run this command to derive the file from \
             the inputs as they now stand — where what the generator left on \
             disk differs from the last generation rwv accepted, it stops to \
             ask which of the two to keep before regenerating.",
            dir.join(crate::path_spelling::native_relative(file_name))
                .display(),
            moved.len()
        );
    }
    edit_owned_digests(dir, |entries| {
        entries.insert(
            file_name.to_string(),
            LedgerEntry::Generated {
                digest: owned_digest(content),
                inputs: at_record,
            },
        );
        Ok(LedgerEdit::Changed)
    })
}

/// The inputs of a generation, read before the generator that consumes them
/// runs.
///
/// rwv never locks the working tree, so an editor, a build, a landing sync or a
/// second rwv may write one of these files while the generator is running or
/// while its output is on its way to the ledger. This carries the reading taken
/// before the generation so [`stamp_owned_generation`] can take a second one at
/// the moment of recording and refuse across a disagreement: what the ledger
/// claims is then always something rwv observed, whoever else was writing.
///
/// The window before the first reading is not covered and does not need to be —
/// what precedes the observation is what the generation ran on.
pub struct ObservedInputs {
    project_dir: std::path::PathBuf,
    project: ProjectName,
    workspace_root: std::path::PathBuf,
    generated: String,
    at_observation: BTreeMap<String, String>,
}

impl ObservedInputs {
    /// Read what the generation of `generated` in `project_dir` is about to
    /// consume.
    pub fn observe(
        project_dir: &Path,
        project: &ProjectName,
        workspace_root: &Path,
        generated: &str,
    ) -> Self {
        Self {
            at_observation: generation_inputs(project_dir, project, workspace_root, generated),
            generated: generated.to_owned(),
            project_dir: project_dir.to_path_buf(),
            project: project.clone(),
            workspace_root: workspace_root.to_path_buf(),
        }
    }

    /// The inputs as they stand now, and which of them moved since the
    /// observation.
    fn reread(&self) -> (BTreeMap<String, String>, Vec<String>) {
        let now = generation_inputs(
            &self.project_dir,
            &self.project,
            &self.workspace_root,
            &self.generated,
        );
        let moved = moved_inputs(&self.at_observation, &now);
        (now, moved)
    }
}

/// The paths `before` and `after` disagree about, keyed on the union and
/// sorted.
///
/// Both directions: an input that has appeared since `before` moved the
/// derivation just as much as one whose bytes changed, and an input that has
/// gone away is not evidence that what it produced still holds.
pub(crate) fn moved_inputs(
    before: &BTreeMap<String, String>,
    after: &BTreeMap<String, String>,
) -> Vec<String> {
    before
        .keys()
        .chain(after.keys())
        .filter(|path| before.get(*path) != after.get(*path))
        .cloned()
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect()
}

/// The inputs the generation of `generated` reads, as workspace-relative path
/// to digest, for the project `output_dir` belongs to.
///
/// Of the project manifest that is what its integration is given; of the rwv
/// lock, which commit of each member is on disk. What else either file says
/// moves no digest here.
///
/// **What is deliberately absent: the members' own manifests.** A member
/// `Cargo.toml` is a genuine input to the `Cargo.lock` cargo-workspace
/// produces, so a member manifest edited in place under a still lock makes the
/// generated file wrong while every digest here still matches.
///
/// What keeps that from being a hole is that no route from such an edit to a
/// quiet doctor avoids moving the lock. Uncommitted, the member reports
/// `working-tree-drift`; committed, its HEAD leaves the lock behind and the
/// project reports `pin`; and the `rwv lock` that settles either one
/// moves an input recorded here, at which point the staleness axis fires.
/// Hashing every member manifest would grow the ledger with membership,
/// re-hash every member on every doctor run, and still miss an edit to a
/// source file — so the axis stops at the join point every route passes
/// through.
///
/// **What IS included: `path =` dependency target manifests that resolve
/// OUTSIDE the member set.** These have no commit in `rwv.lock` to pin them —
/// the argument above supplies no join point — so their `Cargo.toml` is
/// hashed directly. Editing one and re-running `rwv materialize` would
/// otherwise regenerate `Cargo.lock` and re-stamp within one call, absorbing
/// the change with no signal on any axis; the digest input is the anchor that
/// makes the staleness surface fire between the edit and the next generation.
/// Path targets INSIDE the member set stay absent — the member's own commit
/// still supplies the join point, unchanged.
///
/// **Member SOURCE files are absent for a structural reason, not an
/// oversight.** `cargo generate-lockfile` / `cargo fetch` never execute a
/// build script during resolution, so nothing a `build.rs` or `include!`
/// reads — inside a member or outside every member and every git repo this
/// weave tracks — can move `Cargo.lock`'s bytes. There is no channel here
/// for this map to fail to cover.
///
/// **A digest here describes one instant, and the pairing with the bytes it is
/// stamped beside is [`ObservedInputs`]'s job, not this map's.** Widening the
/// map would not help: an actor writing a tracked input while the generator
/// runs moves an input this map already covers, which is why the guard is a
/// second reading rather than another path.
fn generation_inputs(
    project_dir: &Path,
    project: &ProjectName,
    workspace_root: &Path,
    generated: &str,
) -> BTreeMap<String, String> {
    let given = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME))
        .ok()
        .and_then(|manifest| {
            let (session, vcs) = (
                WorkspaceSession::new(workspace_root),
                crate::vcs::project_vcs(),
            );
            ProjectFiles::new(vcs.as_ref(), &session, project, &manifest, &manifest)
                .given_for(generated)
        });
    let cargo_toml = std::fs::read_to_string(workspace_root.join("Cargo.toml")).ok();
    let lock = LockFile::from_state(&LockFile::path_in(project_dir)).ok();
    inputs_of(project, workspace_root, given, cargo_toml, lock)
}

/// What the generation of `generated` will read for the manifest `files` come
/// to, where the root's `Cargo.toml` is `cargo_toml` and the pins are `lock`'s.
pub(crate) fn generation_inputs_to_be(
    files: &ProjectFiles<'_>,
    workspace_root: &Path,
    generated: &str,
    cargo_toml: Option<String>,
    lock: Option<LockFile>,
) -> BTreeMap<String, String> {
    let given = files.given_for(generated);
    inputs_of(files.project(), workspace_root, given, cargo_toml, lock)
}

fn inputs_of(
    project: &ProjectName,
    workspace_root: &Path,
    given: Option<String>,
    cargo_toml: Option<String>,
    lock: Option<LockFile>,
) -> BTreeMap<String, String> {
    let project_rel = crate::workspace::project_rel_path(project);
    let pins = lock.map(|lock| {
        let pins = lock.iter_entries();
        let pins = pins.map(|(member, entry)| format!("{member} {}\n", entry.version.as_str()));
        pins.collect::<String>()
    });
    let read = [(Manifest::FILE_NAME, given), (LockFile::FILE_NAME, pins)];
    let mut inputs: BTreeMap<String, String> = read
        .into_iter()
        .filter_map(|(name, text)| {
            let digest = owned_digest(text?.as_bytes());
            Some((format!("{project_rel}/{name}"), digest))
        })
        .collect();
    let cargo_toml = cargo_toml.unwrap_or_default();
    inputs.extend(non_member_path_dep_manifest_digests(
        workspace_root,
        &cargo_toml,
    ));
    inputs
}

/// Each `Cargo.toml` a `path =` dependency chain from the workspace members
/// lands on that is NOT itself a member, keyed by a stable workspace-relative
/// spelling of its path.
///
/// The walker is deliberately narrow to the shape it exists to close:
/// cargo-workspace, `path =` deps in the standard `[dependencies]`,
/// `[dev-dependencies]`, `[build-dependencies]` tables (and their
/// `[target.<cfg>.<key>]` variants). It follows deps transitively so a chain
/// through several outside directories is not silently truncated — cargo
/// resolves through every hop, and a hole at hop 2 would be the same bug
/// again one step deeper.
///
/// A missing / unparseable workspace manifest yields an empty map: this is
/// input to a bookkeeping stamp, not the manifest gate, and other axes report
/// the same finding as their own error.
///
/// Symlink resolution is best-effort: `std::fs::canonicalize` is used to
/// classify a target as inside-vs-outside the member set (a symlink into a
/// member must count as inside), and to key the ledger by a canonical
/// absolute path made relative to `workspace_root`. When canonicalization
/// fails the raw path is used, which keeps the map deterministic on
/// filesystems that reject the syscall.
fn non_member_path_dep_manifest_digests(
    workspace_root: &Path,
    ws_text: &str,
) -> BTreeMap<String, String> {
    let Ok(ws_doc) = ws_text.parse::<toml_edit::DocumentMut>() else {
        return BTreeMap::new();
    };
    let members = workspace_members(&ws_doc);
    let member_dirs: BTreeSet<CanonicalPath> = members
        .iter()
        .map(|m| CanonicalPath::of(&workspace_root.join(m)))
        .collect();

    let ws_root_canon = CanonicalPath::of(workspace_root);

    let mut queue: Vec<std::path::PathBuf> = members
        .iter()
        .map(|m| workspace_root.join(m).join("Cargo.toml"))
        .collect();
    let mut seen: BTreeSet<CanonicalPath> = BTreeSet::new();
    let mut outside: BTreeMap<String, String> = BTreeMap::new();

    while let Some(manifest_path) = queue.pop() {
        let manifest_canon = CanonicalPath::of(&manifest_path);
        if !seen.insert(manifest_canon.clone()) {
            continue;
        }
        let manifest_dir = manifest_path
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| workspace_root.to_path_buf());
        let Ok(text) = std::fs::read_to_string(&manifest_path) else {
            continue;
        };
        let Ok(doc) = text.parse::<toml_edit::DocumentMut>() else {
            continue;
        };

        for target_manifest in path_dep_targets(&doc, &manifest_dir) {
            let target_canon = CanonicalPath::of(&target_manifest);
            let target_dir_canon = target_canon
                .parent()
                .unwrap_or_else(|| target_canon.clone());
            let inside_member = member_dirs.iter().any(|m| m.contains(&target_dir_canon));
            if inside_member {
                // Covered by the member's own commit pin — the outer doc
                // spells out the argument. Still enqueue for the walk so a
                // path-dep chain that leaves the member set later is not
                // truncated at an intra-member hop.
                queue.push(target_manifest);
                continue;
            }
            let Ok(content) = std::fs::read(target_canon.as_path()) else {
                queue.push(target_manifest);
                continue;
            };
            let key = workspace_relative_key(
                ws_root_canon.as_path(),
                workspace_root,
                target_canon.as_path(),
            );
            outside.insert(key, owned_digest(&content));
            queue.push(target_manifest);
        }
    }

    outside
}

/// `[workspace].members` as declared.
///
/// A missing `[workspace]` table or `members` array yields an empty list:
/// this is what the cargo-workspace integration writes, so its absence means
/// no members to walk from. Glob entries are skipped — a pattern that
/// matches nothing is not an error, so a glob cannot be "missing", and the
/// bug shape this axis exists to close is measured against named entries.
fn workspace_members(doc: &toml_edit::DocumentMut) -> Vec<String> {
    let Some(members) = doc
        .get("workspace")
        .and_then(|w| w.as_table())
        .and_then(|t| t.get("members"))
        .and_then(|m| m.as_array())
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in members.iter().filter_map(|v| v.as_str()) {
        // Glob members are skipped for the same reason `unfetched_members`
        // skips them: a pattern that matches nothing is not an error, so a
        // glob cannot be "missing" — and a walker over glob matches is
        // wider than this axis wants for v1. Named-entry members carry the
        // shape the bug fixture measures.
        if entry.contains(['*', '?', '[']) {
            continue;
        }
        out.push(entry.to_string());
    }
    out.sort();
    out.dedup();
    out
}

/// Absolute paths to `Cargo.toml` files named by `path = "<rel>"` entries in
/// `doc`, across the standard dep tables and their `[target.<cfg>.<key>]`
/// variants. Missing / non-string `path` values are dropped.
fn path_dep_targets(doc: &toml_edit::DocumentMut, manifest_dir: &Path) -> Vec<std::path::PathBuf> {
    const DEP_KEYS: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];
    let mut targets = Vec::new();

    // Direct dep tables.
    for key in DEP_KEYS {
        collect_path_deps(doc.get(key), manifest_dir, &mut targets);
    }

    // `[target.<cfg>.<key>]` — cargo honors path deps here just like the
    // top-level tables, so a silence here would be the same bug behind a
    // `cfg`.
    if let Some(target) = doc.get("target").and_then(|t| t.as_table()) {
        for (_cfg, cfg_item) in target.iter() {
            let cfg_table = cfg_item.as_table();
            for key in DEP_KEYS {
                let sub = cfg_table.and_then(|t| t.get(key));
                collect_path_deps(sub, manifest_dir, &mut targets);
            }
        }
    }

    targets
}

/// Push every `Cargo.toml` an entry in a dep table's `path = "<rel>"` value
/// resolves to onto `out`. Silent on `path` absent, non-string, or the entry
/// not being a table-shaped dep at all.
fn collect_path_deps(
    deps_item: Option<&toml_edit::Item>,
    manifest_dir: &Path,
    out: &mut Vec<std::path::PathBuf>,
) {
    let Some(deps) = deps_item.and_then(|i| i.as_table()) else {
        return;
    };
    for (_dep_name, dep_item) in deps.iter() {
        let path_str = if let Some(inline) = dep_item.as_inline_table() {
            inline.get("path").and_then(|v| v.as_str())
        } else if let Some(table) = dep_item.as_table() {
            table.get("path").and_then(|i| i.as_str())
        } else {
            None
        };
        if let Some(rel) = path_str {
            out.push(manifest_dir.join(rel).join("Cargo.toml"));
        }
    }
}

/// The ledger key of `target_canon`: its path from the workspace root as rwv
/// spells a path inside a weave, climbing with a leading `..` per level when
/// it lies outside; its wire spelling when no ancestor of the root holds it.
///
/// The canonical root is tried first, so a symlinked workspace root does not
/// spell its own segments twice.
fn workspace_relative_key(ws_root_canon: &Path, ws_root_raw: &Path, target_canon: &Path) -> String {
    if let Ok(rel) = target_canon.strip_prefix(ws_root_canon) {
        return weave_relative(rel);
    }
    if let Ok(rel) = target_canon.strip_prefix(ws_root_raw) {
        return weave_relative(rel);
    }
    let climbed = ws_root_canon
        .ancestors()
        .enumerate()
        .find_map(|(depth, ancestor)| {
            let rel = target_canon.strip_prefix(ancestor).ok()?;
            Some(
                std::iter::repeat_n(Component::ParentDir, depth)
                    .chain(rel.components())
                    .collect::<PathBuf>(),
            )
        });
    match climbed {
        Some(rel) => weave_relative(&rel),
        None => wire_path(target_canon),
    }
}

/// Drop `file_name`'s entry from `dir`'s state file, leaving the other
/// entries. A no-op when there is no entry to drop.
///
/// The counterpart of [`stamp_owned_digest`], for the moment the attested file
/// stops existing: an attestation of what is not there describes nothing, and
/// left behind it is a drift report on a file no verb can produce.
pub fn forget_owned_digest(dir: &Path, file_name: &str) -> anyhow::Result<()> {
    edit_owned_digests(dir, |entries| match entries.remove(file_name) {
        Some(_) => Ok(LedgerEdit::Changed),
        None => Ok(LedgerEdit::Unchanged),
    })
}

/// Replace `dir`'s ledger with an empty one when what is there cannot be read
/// as a ledger, returning the fault that made it unreadable — or `None` when it
/// reads and nothing was written.
///
/// This discards no attestation, because an unreadable ledger holds none that
/// anything can reach: the read every caller in this module goes through maps
/// corruption to the empty map already. What the empty record changes is that
/// the state those callers were computing is now on disk, where
/// [`unreadable_ledger`] can see the fault has gone. It is the recovery
/// [`stamp_owned_digest`] performs as a side effect of stamping, for the
/// callers that have nothing to stamp.
///
/// Two reads, and the second is the deciding one: the first is an unclaimed
/// fast path so a healthy ledger never touches the claim, and by the time the
/// exclusion is held a peer's stamp may already have rewritten the file. A
/// ledger a newer rwv wrote refuses instead.
///
/// `own` is what the new one says of rwv's own writes.
pub(crate) fn reset_unreadable_ledger(
    dir: &Path,
    own: impl FnOnce() -> anyhow::Result<OwnTexts>,
) -> anyhow::Result<Option<LedgerFault>> {
    match unreadable_ledger(dir) {
        None => return Ok(None),
        Some(fault) if fault.newer || fault.earlier.is_some() => {
            return Err(unreadable_refusal(dir, &fault))
        }
        Some(_) => {}
    }
    LedgerClaim::hold(dir, |claim| {
        let fault_under_claim = unreadable_ledger_for_edit(claim);
        match &fault_under_claim {
            Some(fault) if fault.newer || fault.earlier.is_some() => {
                return Err(unreadable_refusal(dir, fault))
            }
            Some(_) => {
                let last_wrote = own()?;
                let ledger = Ledger {
                    last_wrote,
                    ..Ledger::default()
                };
                write_owned_digests(claim, &ledger)?
            }
            None => {}
        }
        Ok(fault_under_claim)
    })
}

/// The attested files of a project directory as rwv's install hooks found
/// them, so that what the hooks write to one is recorded as the generation it
/// is: an install hook is rwv running an ecosystem tool over derived state rwv
/// owns, whichever integration's hook it was.
pub struct HookWindow {
    dir: std::path::PathBuf,
    before: BTreeMap<String, (Option<String>, ObservedInputs)>,
}

impl HookWindow {
    pub fn open(
        project_dir: &Path,
        project: &ProjectName,
        workspace_root: &Path,
    ) -> anyhow::Result<Self> {
        let before = attested_owned_files(project_dir)?
            .into_iter()
            .map(|name| {
                let digest = std::fs::read(project_dir.join(&name))
                    .ok()
                    .map(|content| owned_digest(&content));
                let inputs = ObservedInputs::observe(project_dir, project, workspace_root, &name);
                (name, (digest, inputs))
            })
            .collect();
        Ok(Self {
            dir: project_dir.to_path_buf(),
            before,
        })
    }

    /// Record each attested file the hooks rewrote, and that no hook recorded
    /// itself, as a generation from the inputs as they stood when the hooks
    /// began. A file the hooks did not touch keeps its record.
    pub fn close(self) -> anyhow::Result<()> {
        for (name, (before, inputs)) in self.before {
            let Ok(content) = std::fs::read(self.dir.join(&name)) else {
                continue;
            };
            let now = owned_digest(&content);
            if before.as_deref() == Some(now.as_str())
                || recorded_digest(&self.dir, &name)?.as_deref() == Some(now.as_str())
            {
                continue;
            }
            stamp_owned_generation(&content, inputs)?;
        }
        Ok(())
    }
}

/// The files `dir`'s ledger attests, in ledger order.
pub fn attested_owned_files(dir: &Path) -> anyhow::Result<Vec<String>> {
    Ok(read_owned_digests(dir)?.into_keys().collect())
}

/// The digest `dir`'s ledger records for `file_name`, if any.
pub(crate) fn recorded_digest(dir: &Path, file_name: &str) -> anyhow::Result<Option<String>> {
    Ok(read_owned_digests(dir)?
        .get(file_name)
        .map(|entry| entry.digest().to_string()))
}

/// Compare `content` against the digest `dir`'s state file records for
/// `file_name`.
///
/// A missing state file or a missing entry yields
/// [`OwnedDigestCheck::NotRecorded`]; a state file that does not parse refuses.
pub fn check_owned_digest(
    dir: &Path,
    file_name: &str,
    content: &[u8],
) -> anyhow::Result<OwnedDigestCheck> {
    Ok(match read_owned_digests(dir)?.get(file_name) {
        None => OwnedDigestCheck::NotRecorded,
        Some(recorded) if recorded.digest() == owned_digest(content) => OwnedDigestCheck::Matches,
        Some(_) => OwnedDigestCheck::Differs,
    })
}

/// Reproduce `source_dir`'s attested owned generated files in `dest_dir`:
/// every file the source's state file names, plus the state file itself.
/// Returns the names carried.
///
/// The ledger is the manifest of what to carry. A file rwv has accepted a
/// generation for cannot be reproduced by re-running the generator — the
/// ecosystem tool resolves against a registry that moves — so a copy is the
/// only way a second checkout can hold the same content.
///
/// A destination file already holding the same content, as a checkout that
/// converts line endings holds a tracked one, is left as it stands. So is one the
/// checkout `tracks` with other content: that is its commit's, and what the
/// destination records of it stays.
///
/// Recorded digests are carried verbatim rather than recomputed: a source
/// sitting on drift it never accepted then reports that same drift on the
/// copy, instead of the copy presenting it as an accepted generation.
pub fn carry_attested_owned_files(
    source_dir: &Path,
    dest_dir: &Path,
    tracks: &dyn Fn(&Path) -> bool,
) -> anyhow::Result<Vec<String>> {
    let mut carried = BTreeMap::new();
    for (name, entry) in read_owned_digests(source_dir)? {
        let Ok(bytes) =
            std::fs::read(source_dir.join(crate::path_spelling::native_relative(&name)))
        else {
            continue;
        };
        let dest = dest_dir.join(crate::path_spelling::native_relative(&name));
        let held = std::fs::read(&dest).is_ok_and(|on_disk| {
            std::str::from_utf8(&bytes).is_ok_and(|text| {
                crate::integrations::merge::holds_text(&on_disk, &text.replace("\r\n", "\n"))
            }) || on_disk == bytes
        });
        if !held && tracks(&dest) {
            continue;
        }
        if !held {
            std::fs::write(&dest, &bytes)
                .with_context(|| format!("copying attested owned file to {}", dest.display()))?;
        }
        carried.insert(name, entry);
    }
    if carried.is_empty() {
        return Ok(vec![]);
    }
    let names: Vec<String> = carried.keys().cloned().collect();
    edit_owned_digests(dest_dir, move |entries| {
        entries.extend(carried);
        Ok(LedgerEdit::Changed)
    })?;
    Ok(names)
}

/// Generated state whose attested inputs no longer describe the checkout.
///
/// One read produces both renderings — the operator's sentence and the typed
/// advisory — because two surfaces that must agree cannot each ask the
/// question separately and still be guaranteed the same answer.
pub struct StaleGeneration {
    /// The generated file, workspace-relative.
    pub generated: String,
    /// The attested inputs that no longer match, workspace-relative and
    /// sorted. Empty when the entry records no inputs at all.
    pub moved_inputs: Vec<String>,
}

impl StaleGeneration {
    /// Whether the entry predates input attestation, in which case nothing is
    /// known to have moved and nothing is known to have stayed.
    pub fn provenance_unknown(&self) -> bool {
        self.moved_inputs.is_empty()
    }
}

/// Attested generated files in `dir` whose recorded inputs no longer match what
/// is on disk under `workspace_root`, in ledger order.
///
/// Present state on both sides: the ledger says which inputs a generation read
/// and what they hashed to, and this re-hashes them now. Nothing is
/// regenerated, no other checkout is consulted, and no history is needed — a
/// workweave answers for itself.
///
/// An entry with no recorded inputs is stale. It is the honest answer: rwv
/// accepted those bytes without recording what produced them, so it cannot say
/// they still follow from anything.
pub fn stale_generations(
    project_dir: &Path,
    project: &ProjectName,
    workspace_root: &Path,
) -> anyhow::Result<Vec<StaleGeneration>> {
    let entries = read_owned_digests(project_dir)?;
    let project_rel = crate::workspace::project_rel_path(project);
    Ok(entries
        .into_iter()
        .filter_map(|(name, entry)| {
            let generated = format!("{project_rel}/{name}");
            let Some(recorded) = entry.inputs() else {
                return Some(StaleGeneration {
                    generated,
                    moved_inputs: Vec::new(),
                });
            };
            let current = generation_inputs(project_dir, project, workspace_root, &name);
            let moved = moved_inputs(recorded, &current);
            (!moved.is_empty()).then_some(StaleGeneration {
                generated,
                moved_inputs: moved,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(root: &str, target: &str) -> String {
        workspace_relative_key(Path::new(root), Path::new(root), Path::new(target))
    }

    #[test]
    fn a_digest_reads_text_in_either_line_ending_spelling_and_other_bytes_as_they_are() {
        assert_eq!(owned_digest(b"a\r\nb\r\n"), owned_digest(b"a\nb\n"));
        assert_ne!(owned_digest(b"a\nb\n"), owned_digest(b"a\nc\n"));
        let binary_crlf = [0xff, b'\r', b'\n'];
        let binary_lf = [0xff, b'\n'];
        assert_ne!(owned_digest(&binary_crlf), owned_digest(&binary_lf));
    }

    #[test]
    fn a_digest_is_the_same_however_the_content_is_cut_into_pieces() {
        struct ByteByByte<'a>(&'a [u8]);
        impl Read for ByteByByte<'_> {
            fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
                let one = into.len().min(1);
                self.0.read(&mut into[..one])
            }
        }
        let sha = |bytes: &[u8]| {
            use sha2::{Digest, Sha256};
            format!("sha256:{:x}", Sha256::digest(bytes))
        };
        let texts: [(&[u8], &[u8]); 7] = [
            (b"", b""),
            (b"a\r\nb\r\n", b"a\nb\n"),
            (b"a\r\r\nb\r", b"a\r\nb\r"),
            (
                "\u{fc}\u{20ac}\u{1f41f}\r\n".as_bytes(),
                "\u{fc}\u{20ac}\u{1f41f}\n".as_bytes(),
            ),
            (b"a\r\n\xff\r\n", b"a\r\n\xff\r\n"),
            (b"a\r\n\xe2\x82", b"a\r\n\xe2\x82"),
            (b"\xc3\r\n", b"\xc3\r\n"),
        ];
        for (content, as_text) in texts {
            let expected = (sha(as_text), sha(content));
            assert_eq!(digests_of(&mut ByteByByte(content)).unwrap(), expected);
            assert_eq!(digests_of(&mut &*content).unwrap(), expected);
        }
        let long = "\u{20ac}\r\n".repeat(100_000);
        let expected = (
            sha(long.replace("\r\n", "\n").as_bytes()),
            sha(long.as_bytes()),
        );
        assert_eq!(digests_of(&mut long.as_bytes()).unwrap(), expected);
    }

    #[cfg(unix)]
    #[test]
    fn a_backslash_in_a_unix_name_stays_part_of_the_ledger_key() {
        assert_eq!(
            key("/w/ws", "/w/ws/crates/a\\b/Cargo.toml"),
            "crates/a\\b/Cargo.toml"
        );
        assert_ne!(
            key("/w/ws", "/w/ws/crates/a\\b/Cargo.toml"),
            key("/w/ws", "/w/ws/crates/a/b/Cargo.toml"),
            "`a\\b` and `a/b` are two directories, so two keys"
        );
        assert_eq!(key("/w/ws", "/w/x\\y/Cargo.toml"), "../x\\y/Cargo.toml");
        assert_eq!(key("/w/ws", "/y/Cargo.toml"), "../../y/Cargo.toml");
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_ledger_key_is_slash_separated_inside_beside_and_across_drives() {
        assert_eq!(
            key(r"C:\w\ws", r"C:\w\ws\crates\a\Cargo.toml"),
            "crates/a/Cargo.toml"
        );
        assert_eq!(key(r"C:\w\ws", r"C:\w\x\Cargo.toml"), "../x/Cargo.toml");
        assert_eq!(key(r"C:\w\ws", r"C:\y\Cargo.toml"), "../../y/Cargo.toml");
        assert_eq!(key(r"C:\w\ws", r"D:\x\Cargo.toml"), "D:/x/Cargo.toml");
    }

    #[test]
    fn check_without_state_file_is_not_recorded() {
        let tmp = crate::tempdir().unwrap();
        assert_eq!(
            check_owned_digest(tmp.path(), "Cargo.lock", b"anything").unwrap(),
            OwnedDigestCheck::NotRecorded,
            "absent state file must skip silently (backward compat)"
        );
    }

    #[test]
    fn check_without_entry_is_not_recorded() {
        let tmp = crate::tempdir().unwrap();
        stamp_owned_digest(tmp.path(), "uv.lock", b"other file").unwrap();
        assert_eq!(
            check_owned_digest(tmp.path(), "Cargo.lock", b"anything").unwrap(),
            OwnedDigestCheck::NotRecorded,
            "state file present but no entry for this file must skip silently"
        );
    }

    #[test]
    fn stamp_then_check_same_content_matches() {
        let tmp = crate::tempdir().unwrap();
        stamp_owned_digest(tmp.path(), "Cargo.lock", b"version = 3\n").unwrap();
        assert_eq!(
            check_owned_digest(tmp.path(), "Cargo.lock", b"version = 3\n").unwrap(),
            OwnedDigestCheck::Matches
        );
    }

    #[test]
    fn stamp_then_check_mutated_content_differs() {
        let tmp = crate::tempdir().unwrap();
        stamp_owned_digest(tmp.path(), "Cargo.lock", b"version = 3\n").unwrap();
        assert_eq!(
            check_owned_digest(tmp.path(), "Cargo.lock", b"version = 4\n").unwrap(),
            OwnedDigestCheck::Differs,
            "any byte-level mutation must be visible"
        );
    }

    #[test]
    fn restamp_updates_recorded_digest() {
        let tmp = crate::tempdir().unwrap();
        stamp_owned_digest(tmp.path(), "Cargo.lock", b"old").unwrap();
        stamp_owned_digest(tmp.path(), "Cargo.lock", b"new").unwrap();
        assert_eq!(
            check_owned_digest(tmp.path(), "Cargo.lock", b"new").unwrap(),
            OwnedDigestCheck::Matches,
            "re-stamp must accept the new content"
        );
        assert_eq!(
            check_owned_digest(tmp.path(), "Cargo.lock", b"old").unwrap(),
            OwnedDigestCheck::Differs,
            "the previously-recorded digest must be replaced"
        );
    }

    #[test]
    fn stamp_preserves_other_entries() {
        let tmp = crate::tempdir().unwrap();
        stamp_owned_digest(tmp.path(), "Cargo.lock", b"cargo bytes").unwrap();
        stamp_owned_digest(tmp.path(), "uv.lock", b"uv bytes").unwrap();
        assert_eq!(
            check_owned_digest(tmp.path(), "Cargo.lock", b"cargo bytes").unwrap(),
            OwnedDigestCheck::Matches,
            "stamping a second file must not clobber the first entry"
        );
        assert_eq!(
            check_owned_digest(tmp.path(), "uv.lock", b"uv bytes").unwrap(),
            OwnedDigestCheck::Matches
        );
    }

    #[test]
    fn a_state_file_a_newer_rwv_wrote_refuses_every_reader_and_the_reset() {
        let tmp = crate::tempdir().unwrap();
        stamp_owned_digest(tmp.path(), "Cargo.lock", b"x").unwrap();
        let path = tmp.path().join(OWNED_DIGESTS_FILE);
        let mut held: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        held["later-field"] = serde_json::json!(1);
        let newer = serde_json::to_string(&held).unwrap();
        std::fs::write(&path, &newer).unwrap();
        let refused = |e: anyhow::Error| {
            assert_eq!(
                crate::refusal::kind_of(&e),
                Some(RefusalKind::UnreadableOwnedState)
            );
            let said = format!("{e:#}");
            assert!(said.contains("later-field"), "{said}");
            assert!(said.contains("written by a newer rwv"), "{said}");
            assert!(!said.contains("rebuilds it"), "{said}");
        };
        refused(check_owned_digest(tmp.path(), "Cargo.lock", b"x").unwrap_err());
        refused(stamp_owned_digest(tmp.path(), "Cargo.lock", b"x").unwrap_err());
        refused(surfaced_links(tmp.path()).unwrap_err());
        assert!(unreadable_ledger(tmp.path()).is_some_and(|fault| fault.newer));
        refused(reset_unreadable_ledger(tmp.path(), || Ok(OwnTexts::default())).unwrap_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
    }

    #[test]
    fn the_flat_map_an_earlier_release_wrote_is_migrated_not_rebuilt_or_refused_as_newer() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join(OWNED_DIGESTS_FILE);
        let flat = r#"{"Cargo.lock":"sha256:00"}"#;
        std::fs::write(&path, flat).unwrap();
        assert!(unreadable_ledger(tmp.path())
            .is_some_and(|fault| !fault.newer && fault.earlier.is_some()));
        let refused = reset_unreadable_ledger(tmp.path(), || Ok(OwnTexts::default())).unwrap_err();
        assert_eq!(
            crate::refusal::kind_of(&refused),
            Some(RefusalKind::Unmigrated),
            "{refused:#}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), flat);
        let refused = read_owned_digests(tmp.path()).unwrap_err();
        assert!(format!("{refused:#}").contains("rwv doctor --migrate"));
    }

    #[test]
    fn a_corrupt_state_file_refuses_every_reader_until_it_is_reset() {
        let tmp = crate::tempdir().unwrap();
        std::fs::write(tmp.path().join(OWNED_DIGESTS_FILE), "not json {{{").unwrap();
        let refused = |e: anyhow::Error| {
            assert_eq!(
                crate::refusal::kind_of(&e),
                Some(RefusalKind::UnreadableOwnedState)
            );
            assert!(
                format!("{e:#}").contains("`rwv materialize` rebuilds it"),
                "{e:#}"
            );
        };
        refused(check_owned_digest(tmp.path(), "Cargo.lock", b"x").unwrap_err());
        refused(stamp_owned_digest(tmp.path(), "Cargo.lock", b"x").unwrap_err());
        refused(surfaced_links(tmp.path()).unwrap_err());
        assert!(unreadable_ledger(tmp.path()).is_some());
        assert!(
            reset_unreadable_ledger(tmp.path(), || Ok(OwnTexts::default()))
                .unwrap()
                .is_some()
        );
        assert_eq!(unreadable_ledger(tmp.path()), None);
        stamp_owned_digest(tmp.path(), "Cargo.lock", b"x").unwrap();
        assert_eq!(
            check_owned_digest(tmp.path(), "Cargo.lock", b"x").unwrap(),
            OwnedDigestCheck::Matches
        );
    }

    #[test]
    fn absence_is_not_a_fault() {
        let tmp = crate::tempdir().unwrap();
        assert_eq!(unreadable_ledger(tmp.path()), None, "no ledger at all");
        stamp_owned_digest(tmp.path(), "Cargo.lock", b"x").unwrap();
        assert_eq!(
            unreadable_ledger(tmp.path()),
            None,
            "a readable ledger holding no entry for some other file"
        );
        assert_eq!(
            check_owned_digest(tmp.path(), "uv.lock", b"y").unwrap(),
            OwnedDigestCheck::NotRecorded
        );
    }

    #[test]
    fn state_file_is_json_map_with_sha256_prefixed_digests() {
        let tmp = crate::tempdir().unwrap();
        stamp_owned_digest(tmp.path(), "Cargo.lock", b"content").unwrap();
        let text = std::fs::read_to_string(tmp.path().join(OWNED_DIGESTS_FILE)).unwrap();
        let ledger: serde_json::Value = serde_json::from_str(&text).unwrap();
        let digest = ledger["generated"]["Cargo.lock"]
            .as_str()
            .expect("entry must exist");
        assert!(
            digest.starts_with("sha256:"),
            "digest must be self-describing: {digest}"
        );
        assert_eq!(
            digest.len(),
            7 + 64,
            "sha256 hex digest must be 64 chars after the prefix: {digest}"
        );
    }

    /// The ledger's location is a function of the named directory alone.
    ///
    /// A symlink at `<dir>/<file>` whose target sits in another directory
    /// is the one fixture that separates that from anchoring the ledger
    /// beside the generated file's real inode — the two agree everywhere
    /// else, because the kernel resolves symlinked *directory* components
    /// on the way to `<dir>/.rwv-owned-digests` regardless. Anchoring to
    /// the target would put the ledger where none of this module's readers
    /// look, starting with [`carry_attested_owned_files`].
    #[test]
    fn ledger_anchors_to_the_named_directory() {
        let tmp = crate::tempdir().unwrap();
        let project_dir = tmp.path().join("projects/web-app");
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("Cargo.lock"), b"version = 3\n").unwrap();
        crate::symlink::create(
            &elsewhere.join("Cargo.lock"),
            &project_dir.join("Cargo.lock"),
            crate::symlink::LinkTarget::File,
        )
        .unwrap();
        assert_eq!(
            std::fs::read(project_dir.join("Cargo.lock")).unwrap(),
            b"version = 3\n",
            "fixture must resolve through the symlink to elsewhere's content"
        );

        stamp_owned_digest(&project_dir, "Cargo.lock", b"version = 3\n").unwrap();

        assert!(
            project_dir.join(OWNED_DIGESTS_FILE).exists(),
            "the stamp must write the ledger in the directory it was given"
        );
        assert!(
            !elsewhere.join(OWNED_DIGESTS_FILE).exists(),
            "and nowhere else — the file's target directory is not the caller's"
        );
        assert_eq!(
            check_owned_digest(&project_dir, "Cargo.lock", b"version = 3\n").unwrap(),
            OwnedDigestCheck::Matches
        );
        assert_eq!(
            check_owned_digest(&elsewhere, "Cargo.lock", b"version = 3\n").unwrap(),
            OwnedDigestCheck::NotRecorded,
            "the check must read the same directory the stamp wrote"
        );
    }

    /// [`carry_attested_owned_files`] takes the directory straight and has
    /// no file path to resolve, so a stamp that resolved one would put the
    /// ledger somewhere the fork cannot read: the source would hand over
    /// nothing and the copy would arrive unattested, silently.
    #[test]
    fn carry_reads_the_ledger_the_stamp_wrote_for_a_symlinked_file() {
        let tmp = crate::tempdir().unwrap();
        let source = tmp.path().join("source");
        let elsewhere = tmp.path().join("elsewhere");
        let dest = tmp.path().join("dest");
        for dir in [&source, &elsewhere, &dest] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(elsewhere.join("Cargo.lock"), b"version = 3\n").unwrap();
        crate::symlink::create(
            &elsewhere.join("Cargo.lock"),
            &source.join("Cargo.lock"),
            crate::symlink::LinkTarget::File,
        )
        .unwrap();
        stamp_owned_digest(&source, "Cargo.lock", b"version = 3\n").unwrap();

        assert_eq!(
            carry_attested_owned_files(&source, &dest, &|_| false).unwrap(),
            vec!["Cargo.lock"]
        );
        assert_eq!(
            std::fs::read(dest.join("Cargo.lock")).unwrap(),
            b"version = 3\n"
        );
        assert_eq!(
            check_owned_digest(&dest, "Cargo.lock", b"version = 3\n").unwrap(),
            OwnedDigestCheck::Matches
        );
    }

    #[test]
    fn stamp_ensures_digests_file_ignored() {
        // Non-git directory: stamp must write a .gitignore fallback so the
        // state file never appears as an untracked file in a dirty-tree
        // check.
        let tmp = crate::tempdir().unwrap();
        stamp_owned_digest(tmp.path(), "Cargo.lock", b"version = 3\n").unwrap();

        let gitignore = tmp.path().join(".gitignore");
        assert!(
            gitignore.exists(),
            "stamp must create .gitignore when dir is not a git repo"
        );
        let content = std::fs::read_to_string(&gitignore).unwrap();
        assert!(
            content.contains(OWNED_DIGESTS_FILE),
            "stamp must ensure {OWNED_DIGESTS_FILE} is ignored: {content:?}"
        );
    }

    #[test]
    fn stamp_ignore_is_idempotent() {
        // A second stamp must not duplicate the ignore entry. Counted by whole
        // line: the claim file's name has the ledger's as a prefix, so a
        // substring count reads one entry for each of the two names.
        let tmp = crate::tempdir().unwrap();
        stamp_owned_digest(tmp.path(), "Cargo.lock", b"v1").unwrap();
        stamp_owned_digest(tmp.path(), "Cargo.lock", b"v2").unwrap();

        let gitignore = tmp.path().join(".gitignore");
        let content = std::fs::read_to_string(&gitignore).unwrap();
        for name in [OWNED_DIGESTS_FILE, OWNED_DIGESTS_CLAIM_FILE] {
            let occurrences = content.lines().filter(|line| line.trim() == name).count();
            assert_eq!(
                occurrences, 1,
                "ignore entry for {name} must not be duplicated on re-stamp: {content:?}"
            );
        }
    }

    /// A stamp holds the claim only while it runs. Left behind, it is the
    /// wedge every later stamp in this directory would hit.
    #[test]
    fn a_finished_stamp_leaves_no_claim_behind() {
        let tmp = crate::tempdir().unwrap();
        stamp_owned_digest(tmp.path(), "Cargo.lock", b"v1").unwrap();
        assert!(
            !tmp.path().join(OWNED_DIGESTS_CLAIM_FILE).exists(),
            "the claim must be released when the read-modify-write ends"
        );
        // The no-op arm of the edit takes the claim too, and must release it.
        forget_owned_digest(tmp.path(), "never-stamped.lock").unwrap();
        assert!(
            !tmp.path().join(OWNED_DIGESTS_CLAIM_FILE).exists(),
            "an edit that changes nothing must still release its claim"
        );
    }

    /// A claim that cannot be removed refuses every later stamp in this
    /// directory, so the edit that left it behind must say so — even though
    /// the edit itself succeeded.
    #[test]
    #[cfg(unix)]
    fn a_release_that_keeps_failing_is_reported_with_the_file_left_behind() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path().join("ledger");
        std::fs::create_dir(&dir).unwrap();
        let writable = std::fs::metadata(&dir).unwrap().permissions();

        let result = edit_owned_digests(&dir, |_| {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555))?;
            Ok(LedgerEdit::Unchanged)
        });
        std::fs::set_permissions(&dir, writable).unwrap();

        let message = format!(
            "{:#}",
            result.expect_err("a release that failed must not be reported as success")
        );
        assert!(
            message.contains(OWNED_DIGESTS_CLAIM_FILE) && message.contains("takes it over"),
            "the error must name the claim left behind and what clears it: {message}"
        );
        assert!(
            dir.join(OWNED_DIGESTS_CLAIM_FILE).exists(),
            "the release failed, so the claim is still there to report"
        );
    }

    /// A claim file whose holder died is taken over by the next stamp, which
    /// does not refuse it as held.
    #[test]
    fn an_abandoned_claim_is_taken_over_by_the_next_stamp() {
        let tmp = crate::tempdir().unwrap();
        let claim = tmp.path().join(OWNED_DIGESTS_CLAIM_FILE);
        std::fs::write(&claim, "pid 999999 host elsewhere\n").unwrap();

        stamp_owned_digest(tmp.path(), "Cargo.lock", b"v1")
            .expect("a claim nobody holds must not refuse the stamp");

        assert!(!claim.exists());
        assert_eq!(
            check_owned_digest(tmp.path(), "Cargo.lock", b"v1").unwrap(),
            OwnedDigestCheck::Matches
        );
    }

    /// A stamp that meets a claim a running process holds waits for it to be
    /// let go, then lands: stamping over the holder loses its entry, and
    /// refusing a holder that is only slow fails a stamp that would have
    /// landed.
    #[test]
    fn a_stamp_beside_a_held_claim_waits_for_it_and_then_lands() {
        let tmp = crate::tempdir().unwrap();
        let held = crate::durable_file::claim(&tmp.path().join(OWNED_DIGESTS_CLAIM_FILE)).unwrap();
        let (let_go, released) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            released.recv().unwrap();
            held.release().unwrap();
        });
        let stamper = std::thread::spawn({
            let dir = tmp.path().to_path_buf();
            move || stamp_owned_digest(&dir, "Cargo.lock", b"v1")
        });
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(
            check_owned_digest(tmp.path(), "Cargo.lock", b"v1").unwrap(),
            OwnedDigestCheck::NotRecorded,
            "the stamp did not wait for the claim's holder"
        );
        let_go.send(()).unwrap();
        holder.join().unwrap();
        stamper.join().unwrap().unwrap();
        assert_eq!(
            check_owned_digest(tmp.path(), "Cargo.lock", b"v1").unwrap(),
            OwnedDigestCheck::Matches
        );
        assert!(!tmp.path().join(OWNED_DIGESTS_CLAIM_FILE).exists());
    }

    /// A closure that decides mid-edit not to write must be able to say so
    /// and have it reach the caller as an error — not fall back to
    /// [`LedgerEdit::Unchanged`], which [`edit_owned_digests`] also takes for
    /// a legitimate no-op and publishes as `Ok(())`.
    #[test]
    fn a_refusing_edit_reaches_the_caller_and_writes_nothing() {
        let tmp = crate::tempdir().unwrap();
        stamp_owned_digest(tmp.path(), "Cargo.lock", b"before").unwrap();

        let result = edit_owned_digests(tmp.path(), |entries| {
            entries.insert(
                "Cargo.lock".to_string(),
                LedgerEntry::Adopted(owned_digest(b"corrupted")),
            );
            Err(anyhow::anyhow!("refusing"))
        });

        assert!(
            result.is_err(),
            "a refusal must surface as Err, not the Ok(()) a bare Unchanged gives"
        );
        assert_eq!(
            check_owned_digest(tmp.path(), "Cargo.lock", b"before").unwrap(),
            OwnedDigestCheck::Matches,
            "the in-memory mutation the closure made before refusing must never \
             reach disk"
        );
    }

    /// A source whose on-disk bytes have drifted from its record is the
    /// case that separates carrying the recorded digest from recomputing
    /// one: the copy must report the same drift the source does.
    #[test]
    fn carry_reproduces_content_and_the_source_verdict() {
        let tmp = crate::tempdir().unwrap();
        let source = tmp.path().join("source");
        let dest = tmp.path().join("dest");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&dest).unwrap();

        std::fs::write(source.join("accepted.lock"), b"accepted bytes").unwrap();
        stamp_owned_digest(&source, "accepted.lock", b"accepted bytes").unwrap();

        let drifted = source.join("drifted.lock");
        std::fs::write(&drifted, b"stamped bytes").unwrap();
        stamp_owned_digest(&source, "drifted.lock", b"stamped bytes").unwrap();
        std::fs::write(&drifted, b"bytes written behind rwv's back").unwrap();

        let carried = carry_attested_owned_files(&source, &dest, &|_| false).unwrap();
        assert_eq!(carried, vec!["accepted.lock", "drifted.lock"]);

        assert_eq!(
            std::fs::read(dest.join("accepted.lock")).unwrap(),
            b"accepted bytes"
        );
        assert_eq!(
            check_owned_digest(&dest, "accepted.lock", b"accepted bytes").unwrap(),
            OwnedDigestCheck::Matches
        );
        assert_eq!(
            std::fs::read(dest.join("drifted.lock")).unwrap(),
            b"bytes written behind rwv's back"
        );
        assert_eq!(
            check_owned_digest(&dest, "drifted.lock", b"bytes written behind rwv's back").unwrap(),
            OwnedDigestCheck::Differs,
            "the copy must inherit the source's record, not a fresh stamp of \
             content rwv never accepted"
        );
    }

    #[test]
    fn carry_attests_only_what_it_copied() {
        let tmp = crate::tempdir().unwrap();
        let source = tmp.path().join("source");
        let dest = tmp.path().join("dest");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&dest).unwrap();

        std::fs::write(source.join("Cargo.lock"), b"version = 4\n").unwrap();
        stamp_owned_digest(&source, "Cargo.lock", b"version = 4\n").unwrap();
        stamp_owned_digest(&source, "deleted.lock", b"gone").unwrap();

        let carried = carry_attested_owned_files(&source, &dest, &|_| false).unwrap();
        assert_eq!(carried, vec!["Cargo.lock"]);
        assert!(
            !dest.join("deleted.lock").exists(),
            "an entry whose file is gone has nothing to reproduce"
        );
        assert_eq!(
            check_owned_digest(&dest, "deleted.lock", b"gone").unwrap(),
            OwnedDigestCheck::NotRecorded,
            "and the copy must not attest a file it does not hold"
        );
    }

    #[test]
    fn carry_from_a_source_with_no_record_writes_nothing() {
        let tmp = crate::tempdir().unwrap();
        let source = tmp.path().join("source");
        let dest = tmp.path().join("dest");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(source.join("Cargo.lock"), b"unstamped").unwrap();

        assert!(carry_attested_owned_files(&source, &dest, &|_| false)
            .unwrap()
            .is_empty());
        assert!(
            !dest.join(OWNED_DIGESTS_FILE).exists(),
            "no record at the source means no record to carry"
        );
        assert!(
            !dest.join("Cargo.lock").exists(),
            "an unstamped file is not attested owned state"
        );
    }
}
