//! Manifest types: `rwv.toml` and `rwv.lock` parsing and representation.
//!
//! These types model the on-disk format and the resolved in-memory
//! representation. Parsing produces a `Manifest`; locking produces a `LockFile`.

use crate::integration::Integration;
use crate::registry::RegistryName;
use crate::state_file::{StateFile, StatePath};
use crate::vcs::{RawRevisionId, ResolvedRevisionId, TrackingRef};
use crate::workspace::PROJECTS_DIR;
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

pub(crate) mod census;
mod edit;
pub(crate) mod ignore_list;

// ---------------------------------------------------------------------------
// Newtypes — distinguish semantically different strings at the type level
// ---------------------------------------------------------------------------

/// A local path relative to the workspace root (e.g., `github/chatly/server`).
///
/// ## Separator contract
///
/// `RepoPath` values are always forward-slash (`/`) separated, matching the
/// portable convention described in the repoweave manifest spec.
/// Backslashes are rejected at every construction site — both at serde
/// deserialization and via [`RepoPath::new`] — so a manifest authored on
/// Windows (which might produce `github\acme\server`) is caught immediately
/// rather than silently mismatching the forward-slash paths written by
/// sync/fetch. This mirrors the approach Cargo uses for `Cargo.toml` — the
/// recorded path stays portable; conversion to native OS paths happens at
/// filesystem-boundary calls via [`RepoPath::as_path`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct RepoPath(String);

/// Typed error returned by [`RepoPath::new`].
///
/// Each variant corresponds to a specific validation rule; callers can
/// `match` on the variant to distinguish failure modes without parsing
/// the error message string.
///
/// `From<RepoPathError> for anyhow::Error` is provided automatically by
/// `anyhow` because `RepoPathError` implements `std::error::Error + Send +
/// Sync + 'static`, so existing `?`-based call-chains in anyhow-returning
/// callers continue to work without any changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoPathError {
    /// The path contains a backslash (`\`).
    ///
    /// `RepoPath` values must use forward-slash (`/`) separators. A location
    /// on disk takes its `RepoPath` from [`RepoPath::below`], which reads the
    /// separators the host writes.
    Backslash(String),
    /// The path is the spelling of the project repo's [`RepoKey`], which
    /// names no member.
    ProjectRepo,
}

impl fmt::Display for RepoPathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Backslash(s) => write!(
                f,
                "backslash not allowed in RepoPath '{s}'; \
                 use forward slash (e.g. `github/acme/server` not `github\\acme\\server`)"
            ),
            Self::ProjectRepo => write!(
                f,
                "`{PROJECT_REPO_SPELLING}` names the project repo, so no member can live at that path"
            ),
        }
    }
}

impl std::error::Error for RepoPathError {}

/// Why [`RepoPath::below`] names no member path for a location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BelowError {
    /// The location is not below the root, name by name.
    NotBelow,
    /// The location is below the root, and no member path spells it.
    Unspellable(UnspellableLocation),
}

/// What keeps a location below a weave root from being a member path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnspellableLocation {
    /// One of its directory names holds a `\`: a character in a Unix
    /// filename, and one no member path holds.
    Backslash(String),
    /// One of its directory names is not Unicode, and a member path is text.
    NotUnicode(std::ffi::OsString),
    /// Its names spell a path [`RepoPath::new`] refuses.
    Rejected(RepoPathError),
}

impl fmt::Display for UnspellableLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Backslash(name) => write!(
                f,
                "the directory name '{name}' holds a `\\`, which no member path can hold"
            ),
            Self::NotUnicode(name) => write!(
                f,
                "the directory name {name:?} is not Unicode, and a member path is text"
            ),
            Self::Rejected(e) => write!(f, "{e:#}"),
        }
    }
}

/// Validate that a `RepoPath` string contains no backslashes.
///
/// Returns `Err(RepoPathError)` when validation fails.
/// Shared by [`RepoPath::new`] and the [`serde::Deserialize`] impl so both
/// paths produce the same error text.
fn validate_repo_path(s: &str) -> Result<(), RepoPathError> {
    if s.contains('\\') {
        Err(RepoPathError::Backslash(s.to_owned()))
    } else if s == PROJECT_REPO_SPELLING {
        Err(RepoPathError::ProjectRepo)
    } else {
        Ok(())
    }
}

impl RepoPath {
    /// Construct a `RepoPath`, returning a [`RepoPathError`] if `s` fails validation.
    ///
    /// Currently the only rejection is a backslash in the path; all
    /// `RepoPath` values must use forward-slash separators.  Use
    /// [`RepoPath::as_path`] to convert to a native OS path at
    /// filesystem-boundary calls.
    ///
    /// `?` propagation into `anyhow::Result`-returning callers works
    /// automatically via `From<RepoPathError> for anyhow::Error`.
    pub fn new(s: impl Into<String>) -> Result<Self, RepoPathError> {
        let s = s.into();
        validate_repo_path(&s)?;
        Ok(Self(s))
    }

    /// The member path naming `location`, a place on disk below `root`: its
    /// names from `root` down, joined with `/`.
    ///
    /// Each name is taken as the filesystem holds it. A `\` inside a Unix
    /// name stays in the name, so no member path holds it, rather than
    /// splitting it into two segments that name some other directory.
    pub fn below(root: &Path, location: &Path) -> Result<Self, BelowError> {
        let relative = location
            .strip_prefix(root)
            .map_err(|_| BelowError::NotBelow)?;
        let mut names = Vec::new();
        for component in relative.components() {
            let std::path::Component::Normal(name) = component else {
                return Err(BelowError::NotBelow);
            };
            let Some(name) = name.to_str() else {
                return Err(BelowError::Unspellable(UnspellableLocation::NotUnicode(
                    name.to_owned(),
                )));
            };
            if name.contains('\\') {
                return Err(BelowError::Unspellable(UnspellableLocation::Backslash(
                    name.to_owned(),
                )));
            }
            names.push(name);
        }
        Self::new(names.join("/"))
            .map_err(|e| BelowError::Unspellable(UnspellableLocation::Rejected(e)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The key as a native relative path, one component per segment, so a
    /// join onto a native root is spelled natively throughout.
    pub fn as_path(&self) -> PathBuf {
        crate::path_spelling::native_relative(&self.0)
    }
}

impl fmt::Display for RepoPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> serde::Deserialize<'de> for RepoPath {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        validate_repo_path(&s).map_err(serde::de::Error::custom)?;
        Ok(RepoPath(s))
    }
}

/// How the project repo is written wherever a [`RepoKey`] is: in op-state
/// tip tables, in `--json` records, in the text an operator reads.
const PROJECT_REPO_SPELLING: &str = "(project)";

/// Which repo a per-repo map entry or record is about: a member of the
/// manifest, or the project repo, which is no member.
///
/// The project repo used to stand in the member keyspace as a string no
/// `RepoPath` could be, so every map keyed by one carried a sentinel and every
/// reader compared against it. Here the two are different variants, and the
/// sentinel is written in this type's text form only.
///
/// The text form is the member's path, or `(project)`. It is what op-state and
/// `--json` have always held, so [`Ord`] orders by it and the records keep
/// their bytes. [`serde::Deserialize`] reads exactly that form and nothing
/// looser; [`FromStr`] is the operator's spelling and normalizes it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RepoKey {
    /// The project repo, `projects/<name>`.
    Project,
    /// A manifest repo.
    Member(RepoPath),
}

impl RepoKey {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Project => PROJECT_REPO_SPELLING,
            Self::Member(path) => path.as_str(),
        }
    }

    fn from_record_text(text: &str) -> Result<Self, RepoPathError> {
        if text == PROJECT_REPO_SPELLING {
            Ok(Self::Project)
        } else {
            RepoPath::new(text).map(Self::Member)
        }
    }
}

impl PartialOrd for RepoKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RepoKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.as_str().cmp(other.as_str())
    }
}

impl fmt::Display for RepoKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for RepoKey {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for RepoKey {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::from_record_text(&text).map_err(serde::de::Error::custom)
    }
}

impl schemars::JsonSchema for RepoKey {
    fn schema_name() -> String {
        String::schema_name()
    }

    fn json_schema(generator: &mut schemars::gen::SchemaGenerator) -> schemars::schema::Schema {
        String::json_schema(generator)
    }
}

/// A repo as an operator names it on a flag or an argument: a member's
/// workspace-relative path, or `projects/<name>` for the project repo `<name>`
/// is the project of.
///
/// Unlike a [`RepoKey`], which says "the project repo" of whatever op it is
/// read in, an operand names which project's repo it means, so a flag aimed at
/// another project's repo is refused rather than read as this one's.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RepoOperand {
    Project(ProjectName),
    Member(RepoPath),
}

impl RepoOperand {
    /// The operand that names `key` in the op of `project`.
    pub fn of(key: &RepoKey, project: &ProjectName) -> Self {
        match key {
            RepoKey::Project => Self::Project(project.clone()),
            RepoKey::Member(path) => Self::Member(path.clone()),
        }
    }

    /// The project this operand names the repo of, if it names a project's repo.
    pub fn project(&self) -> Option<&ProjectName> {
        match self {
            Self::Project(name) => Some(name),
            Self::Member(_) => None,
        }
    }
}

impl fmt::Display for RepoOperand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Project(name) => write!(f, "{PROJECTS_DIR}/{name}"),
            Self::Member(path) => f.write_str(path.as_str()),
        }
    }
}

/// Text that names no repo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoOperandError {
    text: String,
}

impl fmt::Display for RepoOperandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a repo is named by its workspace-relative path, or `{PROJECTS_DIR}/<name>` for a \
             project repo, and one branch of a member as `<member>:<branch>` where a verb takes \
             it; got `{}`",
            self.text
        )
    }
}

impl std::error::Error for RepoOperandError {}

impl FromStr for RepoOperand {
    type Err = RepoOperandError;

    /// A repo as an operator types it. A shell's completion routinely prefixes
    /// `./` and appends a separator, and a Windows shell writes the separators
    /// as `\`; all of that names the same repo as the bare path.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let refused = || RepoOperandError { text: s.to_owned() };
        let slashed = s.trim().replace('\\', "/");
        let bare = slashed.trim_start_matches("./").trim_end_matches('/');
        if bare.is_empty() {
            return Err(refused());
        }
        match bare
            .strip_prefix(PROJECTS_DIR)
            .and_then(|rest| rest.strip_prefix('/'))
        {
            Some(name) => ProjectName::new(name)
                .map(Self::Project)
                .map_err(|_| refused()),
            None => match RepoKey::from_record_text(bare) {
                Ok(RepoKey::Member(path)) => Ok(Self::Member(path)),
                Ok(RepoKey::Project) | Err(_) => Err(refused()),
            },
        }
    }
}

/// A repo `--reset-to-upstream` names: bare, the branch the workspace
/// expects it on; `<member>:<branch>`, that one other branch of a member.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ResetOperand {
    pub repo: RepoOperand,
    pub branch: Option<String>,
}

impl fmt::Display for ResetOperand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.branch {
            Some(branch) => write!(f, "{}:{branch}", self.repo),
            None => write!(f, "{}", self.repo),
        }
    }
}

impl FromStr for ResetOperand {
    type Err = RepoOperandError;

    /// Neither a repo path nor a branch name holds `:`, so the first one
    /// separates them.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let Some((repo, branch)) = s.split_once(':') else {
            return Ok(Self {
                repo: s.parse()?,
                branch: None,
            });
        };
        let refused = || RepoOperandError { text: s.to_owned() };
        let repo: RepoOperand = repo.parse().map_err(|_| refused())?;
        if matches!(repo, RepoOperand::Project(_))
            || branch.is_empty()
            || branch.contains(char::is_whitespace)
        {
            return Err(refused());
        }
        Ok(Self {
            repo,
            branch: Some(branch.to_owned()),
        })
    }
}

pub use crate::naming::{
    ProjectName, ProjectNameError, WorkweaveId, WorkweaveName, WorkweaveNameError,
};

// ---------------------------------------------------------------------------
// RepoUrl — a clone source parsed into structured data
// ---------------------------------------------------------------------------

/// A clone source string parsed into its constituent parts.
///
/// Parsing happens once at the boundary via [`FromStr`] / [`Deserialize`],
/// which walks the registry list and returns the first match. Downstream
/// code dispatches on the variant rather than re-parsing.
///
/// `Display` reconstructs the canonical clone URL or shorthand form. For
/// inputs the registry list does not recognize, [`RepoUrl::Unknown`]
/// preserves the raw string verbatim.
#[derive(Debug, Clone)]
pub enum RepoUrl {
    /// `https://{host}/{owner}/{repo}.git` — host matched a domain registry.
    Https {
        registry: RegistryName,
        host: String,
        owner: String,
        repo: String,
    },
    /// `git@{host}:{owner}/{repo}.git` — SCP-style SSH, host matched a domain registry.
    Ssh {
        registry: RegistryName,
        host: String,
        owner: String,
        repo: String,
    },
    /// `{registry}/{owner}/{repo}`.
    Shorthand {
        registry: RegistryName,
        owner: String,
        repo: String,
    },
    /// Anything not matched by a registry — full URL with unknown host,
    /// non-shorthand string, etc. The raw form survives here.
    Unknown(String),
}

impl FromStr for RepoUrl {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // Walk built-in registries; first match wins.
        let registries = crate::registry::builtin_registries();
        for reg in &registries {
            if let Some(url) = reg.matches(s) {
                return Ok(url);
            }
        }
        // Anything else: preserve the raw string.
        Ok(RepoUrl::Unknown(s.to_owned()))
    }
}

impl RepoUrl {
    /// The registry that recognized this URL, when one did.
    pub fn registry(&self) -> Option<&RegistryName> {
        match self {
            Self::Https { registry, .. }
            | Self::Ssh { registry, .. }
            | Self::Shorthand { registry, .. } => Some(registry),
            Self::Unknown(_) => None,
        }
    }

    /// Owner and repo, when the parser could extract them.
    pub fn owner_repo(&self) -> Option<(&str, &str)> {
        match self {
            Self::Https { owner, repo, .. }
            | Self::Ssh { owner, repo, .. }
            | Self::Shorthand { owner, repo, .. } => Some((owner, repo)),
            Self::Unknown(_) => None,
        }
    }

    /// Whether this represents a URL form passable to `git clone`.
    /// HTTPS and SSH are URLs; Shorthand is not. Unknown is decided
    /// by inspecting the raw string.
    pub fn is_url(&self) -> bool {
        match self {
            Self::Https { .. } | Self::Ssh { .. } => true,
            Self::Shorthand { .. } => false,
            Self::Unknown(s) => s.contains("://") || s.starts_with("git@"),
        }
    }

    /// Neither a URL nor registry shorthand: the spelling of a filesystem
    /// path, which names no remote.
    pub fn is_plain_path(&self) -> bool {
        matches!(self, Self::Unknown(_)) && !self.is_url()
    }

    /// Canonical local path `{registry}/{owner}/{repo}` for variants where the
    /// registry is known. Returns `None` for [`Self::Unknown`]. The value is the `RepoPath`
    /// identity spelling, `/`-separated on every platform.
    pub fn local_path(&self) -> Option<String> {
        let registry = self.registry()?;
        let (owner, repo) = self.owner_repo()?;
        Some(crate::registry::canonical_local_path(
            registry.as_str(),
            owner,
            repo,
        ))
    }
}

impl fmt::Display for RepoUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Https {
                host, owner, repo, ..
            } => write!(f, "https://{}/{}/{}.git", host, owner, repo),
            Self::Ssh {
                host, owner, repo, ..
            } => write!(f, "git@{}:{}/{}.git", host, owner, repo),
            Self::Shorthand {
                registry,
                owner,
                repo,
            } => write!(f, "{}/{}/{}", registry.as_str(), owner, repo),
            Self::Unknown(s) => f.write_str(s),
        }
    }
}

impl Serialize for RepoUrl {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for RepoUrl {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse::<RepoUrl>().map_err(serde::de::Error::custom)
    }
}

// ---------------------------------------------------------------------------
// Role — change-resistance level for a repo within a project
// ---------------------------------------------------------------------------

/// How freely code in this repo may be modified within the owning project.
///
/// **Naming.** The variant is spelled `owned` everywhere on the wire
/// (the manifest, `--role` CLI arguments, `--json` output). The legacy
/// `primary` spelling — used before the rename — is **not** accepted by
/// the parser.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    clap::ValueEnum,
    schemars::JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
#[clap(rename_all = "kebab-case")]
pub enum Role {
    /// Your code. Change freely.
    Owned,
    /// Forked upstream. Changes ideally go upstream.
    Fork,
    /// Build dependency. Changes need upstream acceptance.
    Dependency,
    /// Read-only study material. No local changes.
    Reference,
}

impl Role {
    /// Every variant, in the order operator-facing text lists them.
    ///
    /// `--role` parsing and its error text are both derived from this slice,
    /// so a variant missing here is a variant the CLI cannot name. Nothing in
    /// the type system enforces completeness; `tests/source/role_single_mint_test.rs`
    /// does, by matching exhaustively.
    pub const ALL: &'static [Role] = &[Role::Owned, Role::Fork, Role::Dependency, Role::Reference];

    /// Whether this repo should appear in ecosystem workspace configs.
    /// Reference repos are excluded — they're not part of the build graph.
    pub fn is_active(&self) -> bool {
        !matches!(self, Role::Reference)
    }

    /// The spelling this role is no longer accepted under, and the sentence
    /// naming the one that replaced it.
    ///
    /// Manifest loading and `--role` parsing reach this through the same
    /// [`FromStr`], so an operator meets one sentence per migration rather
    /// than one per parser.
    pub const LEGACY_SPELLING: &'static str = "primary";

    pub fn legacy_spelling_hint() -> String {
        format!(
            "the `{legacy}` role spelling is not accepted; the role is \
             spelled `{owned}`",
            legacy = Self::LEGACY_SPELLING,
            owned = Role::Owned
        )
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&crate::wire_token::wire_token(self))
    }
}

/// The `--role` value did not name a [`Role`].
///
/// Carries the offending value so callers can name it; [`fmt::Display`] lists the
/// accepted spellings from [`Role::ALL`] rather than restating them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleParseError(pub String);

impl fmt::Display for RoleParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.eq_ignore_ascii_case(Role::LEGACY_SPELLING) {
            return f.write_str(&Role::legacy_spelling_hint());
        }
        let accepted: Vec<String> = Role::ALL.iter().map(Role::to_string).collect();
        write!(
            f,
            "'{}' is not a recognized role (expected {})",
            self.0,
            accepted.join(", ")
        )
    }
}

impl std::error::Error for RoleParseError {}

impl FromStr for Role {
    type Err = RoleParseError;

    /// Case-insensitive, over the same spellings [`Role`]'s `Display` writes.
    ///
    /// [`Role::LEGACY_SPELLING`] is deliberately absent: it must reach
    /// [`RoleParseError`] so the operator gets the migration sentence
    /// instead of a silent acceptance.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Role::ALL
            .iter()
            .copied()
            .find(|r| r.to_string().eq_ignore_ascii_case(s))
            .ok_or_else(|| RoleParseError(s.to_owned()))
    }
}

/// Deserializes through [`FromStr`] rather than by derive, so that a manifest
/// naming [`Role::LEGACY_SPELLING`] is rejected by [`RoleParseError`] and
/// carries its migration sentence. A derived impl would answer with serde's
/// unknown-variant list, which names every accepted spelling but not the one
/// the operator actually typed.
impl<'de> Deserialize<'de> for Role {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

// ---------------------------------------------------------------------------
// Repo entry — one item in `repositories:`
// ---------------------------------------------------------------------------

/// The version control system backing a repo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VcsType {
    Git,
    // Future: Jj, Sl, Hg
}

impl VcsType {
    pub const ALL: [Self; 1] = [Self::Git];

    /// The backend whose checkout `dir` is, for a directory nothing
    /// declares: `None` where no backend opens it, and a refusal where more
    /// than one does, since picking one would guess.
    pub fn opening(dir: &std::path::Path) -> anyhow::Result<Option<Self>> {
        let opened: Vec<Self> = Self::ALL
            .into_iter()
            .filter(|vcs_type| crate::vcs::vcs_for(*vcs_type).open(dir).is_ok())
            .collect();
        Self::the_one(dir, &opened)
    }

    fn the_one(dir: &std::path::Path, opened: &[Self]) -> anyhow::Result<Option<Self>> {
        match opened {
            [] => Ok(None),
            [one] => Ok(Some(*one)),
            many => Err(crate::untokened!(
                Owed,
                "{} is a checkout of {} at once, and nothing declares which it is: declare \
                 its `type` in the project's rwv.toml",
                dir.display(),
                many.iter()
                    .map(crate::wire_token::wire_token)
                    .collect::<Vec<_>>()
                    .join(" and ")
            )),
        }
    }
}

/// A single repo entry in an `rwv.toml` manifest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoEntry {
    #[serde(rename = "type")]
    pub vcs_type: VcsType,
    pub url: RepoUrl,
    pub branch: TrackingRef,
    pub role: Role,
    #[serde(
        default,
        rename = "recurse-submodules",
        skip_serializing_if = "SubmoduleRecursion::is_recurse"
    )]
    pub recurse_submodules: SubmoduleRecursion,
    /// This member's own `history`, overriding the top-level one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<History>,
}

/// How a weave branch accepts landings and takes its target's work in.
/// `rwv.toml` records it at the top level and per member; no value is the
/// default, so an absent one is unset.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    clap::ValueEnum,
    schemars::JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
#[clap(rename_all = "kebab-case")]
pub enum History {
    /// Fast-forward, else rebase onto the receiving branch.
    Linear,
    /// Fast-forward, else a merge commit.
    Merge,
    /// A landing only fast-forwards; taking the target in rebases.
    FfOnly,
}

impl History {
    pub const ALL: [History; 3] = [History::Linear, History::Merge, History::FfOnly];
}

impl fmt::Display for History {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&crate::wire_token::wire_token(self))
    }
}

impl FromStr for History {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        History::ALL
            .into_iter()
            .find(|h| h.to_string() == s)
            .ok_or_else(|| format!("'{s}' is not a history (expected linear, merge or ff-only)"))
    }
}

/// Whether a new checkout of a member populates the submodules it records;
/// `recurse-submodules` in `rwv.toml`, a boolean, `true` when absent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "bool", into = "bool")]
pub enum SubmoduleRecursion {
    /// From the module data the canonical clone already holds, never the
    /// network; a submodule whose commit is not there stays uninitialized.
    #[default]
    Recurse,
    /// Left uninitialized.
    Skip,
}

impl SubmoduleRecursion {
    fn is_recurse(&self) -> bool {
        *self == SubmoduleRecursion::Recurse
    }
}

impl From<bool> for SubmoduleRecursion {
    fn from(recurse: bool) -> Self {
        if recurse {
            SubmoduleRecursion::Recurse
        } else {
            SubmoduleRecursion::Skip
        }
    }
}

impl From<SubmoduleRecursion> for bool {
    fn from(recursion: SubmoduleRecursion) -> Self {
        recursion == SubmoduleRecursion::Recurse
    }
}

// ---------------------------------------------------------------------------
// Pre-schema member-entry keys
// ---------------------------------------------------------------------------

/// A member-entry key an earlier release wrote, and the key that replaced it.
const PRE_SCHEMA_KEYS: [(&str, &str); 2] =
    [("version", "branch"), ("submodules", "recurse-submodules")];

/// One member entry naming a key an earlier release wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreSchemaKey {
    pub member: String,
    pub key: &'static str,
    pub replacement: &'static str,
}

/// `rwv.toml` names member-entry keys an earlier release wrote.
///
/// It is the one parse failure `rwv doctor --fix` repairs, and a commit other
/// than the checked-out tip holding one declares nothing.
#[derive(Debug)]
pub struct PreSchemaManifest {
    pub keys: Vec<PreSchemaKey>,
    /// The file it was read from; none for text that was not read from one.
    pub path: Option<PathBuf>,
    cause: Option<toml::de::Error>,
}

impl PreSchemaManifest {
    /// One line per renamed key: the member, the key it names, the key it
    /// should name.
    pub fn listing(&self) -> Vec<String> {
        self.keys
            .iter()
            .map(|k| format!("{}: `{}` is now `{}`", k.member, k.key, k.replacement))
            .collect()
    }
}

impl fmt::Display for PreSchemaManifest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(path) = &self.path {
            write!(
                f,
                "failed to parse {} at {}: ",
                Manifest::FILE_NAME,
                path.display()
            )?;
        }
        f.write_str(&format!(
            "{} names member-entry keys an earlier release wrote: ",
            Manifest::FILE_NAME
        ))?;
        let renamed: Vec<String> = PRE_SCHEMA_KEYS
            .iter()
            .filter_map(|(key, replacement)| {
                let members: Vec<&str> = self
                    .keys
                    .iter()
                    .filter(|k| k.key == *key)
                    .map(|k| k.member.as_str())
                    .collect();
                (!members.is_empty())
                    .then(|| format!("`{key}` is now `{replacement}` in {}", members.join(", ")))
            })
            .collect();
        write!(
            f,
            "{}; `rwv doctor --fix` rewrites them and commits only that rewrite",
            renamed.join("; ")
        )
    }
}

impl std::error::Error for PreSchemaManifest {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.cause
            .as_ref()
            .map(|cause| cause as &(dyn std::error::Error + 'static))
    }
}

/// Keys an earlier release read and this one does not, each with why it went.
/// A retired name is never given a new meaning: a release that still reads it
/// would read the new value with the old one. `rwv doctor --fix` removes them.
const RETIRED_KEYS: &[(&[&str], &str)] = &[
    (
        &["lock"],
        "the `[lock]` table was retired: rwv.lock always records commit ids, so there is \
         nothing left to configure",
    ),
    (
        &["workweave", "discard-unrecognized"],
        "`discard-unrecognized` in `[workweave]` was retired: removing what nothing declares \
         disposable at a workweave's root is asked for on each run, with \
         `--discard-unrecognized` on `rwv workweave delete`, or on the continue of a stopped \
         `rwv land --retire`",
    ),
];

/// The retired keys `content` holds, each with why it went; empty when
/// `content` is not TOML.
fn retired_keys(content: &str) -> Vec<&'static str> {
    let Ok(document) = content.parse::<toml::Table>() else {
        return Vec::new();
    };
    RETIRED_KEYS
        .iter()
        .filter(|(path, _)| {
            let Some((last, parents)) = path.split_last() else {
                return false;
            };
            let mut table = &document;
            for parent in parents {
                match table.get(*parent) {
                    Some(toml::Value::Table(inner)) => table = inner,
                    _ => return false,
                }
            }
            table.contains_key(*last)
        })
        .map(|(_, why)| *why)
        .collect()
}

/// Whether `content` holds a key an earlier release read and this one retired.
pub fn holds_retired_keys(content: &str) -> bool {
    !retired_keys(content).is_empty()
}

fn remove_retired_keys(document: &mut toml_edit::DocumentMut) -> bool {
    let mut removed = false;
    for (path, _) in RETIRED_KEYS {
        let Some((last, parents)) = path.split_last() else {
            continue;
        };
        let mut item = Some(document.as_item_mut());
        for parent in parents.iter() {
            item = item.and_then(|item| item.get_mut(*parent));
        }
        if let Some(table) = item.and_then(toml_edit::Item::as_table_like_mut) {
            if table.remove(last).is_some() {
                removed = true;
                let retired: Vec<census::Segment> = path
                    .iter()
                    .map(|key| census::Segment::Key((*key).to_owned()))
                    .collect();
                drop_entries_naming(document, &retired);
            }
        }
    }
    removed
}

fn drop_entries_naming(document: &mut toml_edit::DocumentMut, path: &[census::Segment]) {
    let Some(list) = document
        .get(ignore_list::KEY)
        .and_then(toml_edit::Item::as_array)
    else {
        return;
    };
    let kept: Vec<String> = list
        .iter()
        .filter_map(toml_edit::Value::as_str)
        .filter(|entry| !ignore_list::Pattern::parse(entry).is_ok_and(|p| p.matches(path)))
        .map(str::to_owned)
        .collect();
    if kept.len() == list.len() {
        return;
    }
    match kept.is_empty() {
        true => {
            document.remove(ignore_list::KEY);
        }
        false => {
            document.insert(
                ignore_list::KEY,
                toml_edit::Item::Value(ignore_list::array(&kept)),
            );
        }
    }
}

/// The member entries of `content` that name a key an earlier release wrote,
/// in member order; empty when `content` is not TOML at all.
pub fn pre_schema_keys(content: &str) -> Vec<PreSchemaKey> {
    let Ok(document) = content.parse::<toml::Table>() else {
        return Vec::new();
    };
    let Some(members) = document.get("repositories").and_then(toml::Value::as_table) else {
        return Vec::new();
    };
    members
        .iter()
        .filter_map(|(member, entry)| Some((member, entry.as_table()?)))
        .flat_map(|(member, entry)| {
            PRE_SCHEMA_KEYS
                .iter()
                .filter(|(key, _)| entry.contains_key(*key))
                .map(|(key, replacement)| PreSchemaKey {
                    member: member.clone(),
                    key,
                    replacement,
                })
        })
        .collect()
}

/// Why a pre-schema `rwv.toml` cannot be rewritten mechanically.
#[derive(Debug, PartialEq, Eq)]
pub enum PreSchemaRewriteError {
    NotToml(String),
    BothSpellings { member: String, key: &'static str },
    UnknownValue { member: String, value: String },
}

impl fmt::Display for PreSchemaRewriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotToml(cause) => write!(f, "{} is not TOML: {cause}", Manifest::FILE_NAME),
            Self::BothSpellings { member, key } => write!(
                f,
                "{member} names both `{key}` and its replacement; keep the one you mean"
            ),
            Self::UnknownValue { member, value } => write!(
                f,
                "{member}: `submodules = {value}` is neither \"local\" nor \"skip\""
            ),
        }
    }
}

impl std::error::Error for PreSchemaRewriteError {}

/// A key `rwv.toml` does not take, where it stood, and the value written
/// under it.
#[derive(Debug, Clone, PartialEq)]
pub struct UnknownKey {
    pub place: KeyPlace,
    pub key: String,
    pub value: toml::Value,
    path: census::KeyPath,
    known: Vec<String>,
    line: Option<usize>,
}

/// The table an unknown key stood in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyPlace {
    TopLevel,
    Member(String),
    Integration(String),
    Integrations,
    Workweave,
    /// A table nested in an integration's settings, spelled as a TOML path.
    Nested(String),
}

impl UnknownKey {
    fn at(
        path: census::KeyPath,
        fields: &BTreeMap<census::KeyPath, &'static [&'static str]>,
        document: &toml::Table,
        spans: Option<&toml_edit::ImDocument<&str>>,
    ) -> Self {
        use census::Segment;

        let (parent, key) = match path.split_last() {
            Some((Segment::Key(key), parent)) => (parent, key.clone()),
            _ => (&path[..0], census::spelled(&path)),
        };
        let fields_of = |at: &[Segment]| -> Vec<String> {
            fields
                .get(at)
                .map(|keys| keys.iter().map(|k| (*k).to_owned()).collect())
                .unwrap_or_default()
        };
        let name = |segment: &Segment| match segment {
            Segment::Key(name) => name.clone(),
            Segment::Index(index) => index.to_string(),
        };
        let (place, known) = match parent {
            [] => (KeyPlace::TopLevel, fields_of(parent)),
            [Segment::Key(table), member] if table == "repositories" => {
                (KeyPlace::Member(name(member)), fields_of(parent))
            }
            [Segment::Key(table)] if table == "workweave" => {
                (KeyPlace::Workweave, fields_of(parent))
            }
            [Segment::Key(table)] if table == "integrations" => (
                KeyPlace::Integrations,
                crate::integrations::builtin_integrations()
                    .iter()
                    .map(|i| i.name().to_owned())
                    .collect(),
            ),
            [Segment::Key(table), integration] if table == "integrations" => {
                let integration = name(integration);
                let known = integration_keys(&integration)
                    .unwrap_or_default()
                    .into_iter()
                    .map(str::to_owned)
                    .collect();
                (KeyPlace::Integration(integration), known)
            }
            _ => (KeyPlace::Nested(census::spelled(parent)), fields_of(parent)),
        };
        let value = value_at(document, &path).unwrap_or(toml::Value::Boolean(true));
        let line = spans.and_then(|spans| line_of(spans, &path));
        Self {
            place,
            key,
            value,
            path,
            known,
            line,
        }
    }

    /// The key's path in `rwv.toml`, as a TOML reader writes it.
    pub fn listed_path(&self) -> String {
        census::spelled(&self.path)
    }

    /// The line `rwv status` and `rwv doctor` print for a key this release
    /// read as absent because `ignore-if-unknown` lists it.
    pub fn ignored_line(&self) -> String {
        let nearest = self
            .nearest()
            .map(|nearest| format!("; did you mean `{nearest}`?"))
            .unwrap_or_default();
        format!(
            "ignoring `{}`: listed in `{}`, not known to rwv {}{nearest}",
            self.listed_path(),
            ignore_list::KEY,
            env!("CARGO_PKG_VERSION")
        )
    }

    /// [`Self::spelled`], with the line it stands at where the text is known.
    pub fn located(&self) -> String {
        let at = match self.line {
            Some(line) => format!("{} at line {line}", self.spelled()),
            None => self.spelled(),
        };
        match self.key == ignore_list::KEY && self.place != KeyPlace::TopLevel {
            true => format!(
                "{at}, a top-level key, which TOML reads into the table above it: it stands \
                 before the first table"
            ),
            false => at,
        }
    }

    /// The key as the table it stood in spells it.
    pub fn spelled(&self) -> String {
        match &self.place {
            KeyPlace::TopLevel | KeyPlace::Integrations => format!("`{}`", self.key),
            KeyPlace::Member(member) => format!("`{}` in member {member}", self.key),
            KeyPlace::Integration(name) => format!("`{}` in `[integrations.{name}]`", self.key),
            KeyPlace::Workweave => format!("`{}` in `[workweave]`", self.key),
            KeyPlace::Nested(table) => format!("`{}` in `{table}`", self.key),
        }
    }

    /// The keys the table it stood in takes.
    pub fn known(&self) -> &[String] {
        &self.known
    }

    /// The key this one is the nearest misspelling of, where one is near.
    pub fn nearest(&self) -> Option<String> {
        let known: Vec<&str> = self.known.iter().map(String::as_str).collect();
        nearest_key(&self.key, &known).map(str::to_owned)
    }

    /// The verb that writes the key this one is the nearest misspelling of,
    /// with the value written under it: what the operator meant, kept in the
    /// advice once the key is removed.
    pub fn setter(&self) -> Option<String> {
        let word = |value: &toml::Value| match value {
            toml::Value::String(text) => crate::workspace::quoted(Path::new(text)),
            other => other.to_string(),
        };
        let value = word(&self.value);
        let nearest = self.nearest()?;
        match &self.place {
            KeyPlace::TopLevel => match nearest.as_str() {
                "history" => Some(format!("rwv branch set-history {value}")),
                _ => None,
            },
            KeyPlace::Member(member) => Some(match nearest.as_str() {
                "url" => format!("rwv member set-url {member} {value}"),
                "branch" => format!("rwv member set-branch {member} {value}"),
                "role" => format!("rwv member set-role {member} {value}"),
                "recurse-submodules" => {
                    format!("rwv member set-recurse-submodules {member} {value}")
                }
                "history" => format!("rwv branch set-history {value} --repo {member}"),
                _ => return None,
            }),
            KeyPlace::Integration(name) => match nearest.as_str() {
                IntegrationConfig::ENABLED_KEY => {
                    Some(format!("rwv integration set-enabled {name} {}", self.value))
                }
                key => Some(format!(
                    "rwv integration set {name} {key} '{}'",
                    self.value.to_string().replace('\'', "'\\''")
                )),
            },
            KeyPlace::Integrations | KeyPlace::Nested(_) => None,
            KeyPlace::Workweave => {
                let verb = match nearest.as_str() {
                    "link" => "set-link",
                    "disposable" => "set-disposable",
                    "copy" => "set-copy",
                    _ => return None,
                };
                let paths: Vec<String> = match &self.value {
                    toml::Value::Array(items) => items.iter().map(word).collect(),
                    other => vec![word(other)],
                };
                Some(
                    format!("rwv workweave {verb} {}", paths.join(" "))
                        .trim_end()
                        .to_owned(),
                )
            }
        }
    }
}

fn line_of(spans: &toml_edit::ImDocument<&str>, path: &[census::Segment]) -> Option<usize> {
    let (census::Segment::Key(key), parents) = path.split_last()? else {
        return None;
    };
    let mut item = spans.as_item();
    for segment in parents {
        item = match segment {
            census::Segment::Key(name) => item.get(name.as_str())?,
            census::Segment::Index(index) => item.get(*index)?,
        };
    }
    let (key, value) = item.as_table_like()?.get_key_value(key)?;
    let start = key.span().or_else(|| value.span())?.start;
    Some(spans.raw()[..start].matches('\n').count() + 1)
}

fn value_at(document: &toml::Table, path: &[census::Segment]) -> Option<toml::Value> {
    let mut value = toml::Value::Table(document.clone());
    for segment in path {
        value = match (segment, value) {
            (census::Segment::Key(key), toml::Value::Table(mut table)) => table.remove(key)?,
            (census::Segment::Index(index), toml::Value::Array(mut items)) => {
                (*index < items.len()).then(|| items.swap_remove(*index))?
            }
            _ => return None,
        };
    }
    Some(value)
}

/// The keys the built-in integration `name` reads, `enabled` first; `None`
/// for a name no built-in integration has.
fn integration_keys(name: &str) -> Option<Vec<&'static str>> {
    crate::integrations::builtin_integrations()
        .iter()
        .find(|integration| integration.name() == name)
        .map(|integration| {
            IntegrationConfig::framework_keys(integration.has_install_hook())
                .iter()
                .chain(integration.settings_schema().keys())
                .copied()
                .collect()
        })
}

/// `content` with every key `rwv.toml` does not take removed, at any depth,
/// and the keys removed; a table no built-in integration is named by goes
/// whole. `None` unless something was removed and what is left is a
/// manifest: a file broken some other way is not touched.
pub fn drop_unknown_keys(content: &str) -> Option<(String, Vec<UnknownKey>)> {
    let mut document: toml_edit::DocumentMut = content.parse().ok()?;
    let plain: toml::Table = content.parse().ok()?;
    let listed = Manifest::deserialize(toml::Deserializer::new(content))
        .ok()?
        .ignore_if_unknown;
    let removed: Vec<UnknownKey> = unknown_keys(content, &plain)
        .into_iter()
        .filter(|key| !listed.iter().any(|pattern| pattern.matches(&key.path)))
        .collect();
    for key in &removed {
        remove_at(document.as_item_mut(), &key.path);
    }
    let text = document.to_string();
    (!removed.is_empty() && Manifest::from_toml_str(&text).is_ok()).then_some((text, removed))
}

fn put_at(table: &mut toml::Table, path: &[census::Segment], value: toml::Value) {
    use census::Segment;

    let Some((Segment::Key(last), parents)) = path.split_last() else {
        return;
    };
    let mut at = table;
    for segment in parents {
        let next = match segment {
            Segment::Key(name) => at
                .entry(name.clone())
                .or_insert_with(|| toml::Value::Table(toml::Table::new())),
            Segment::Index(_) => return,
        };
        let Some(inner) = next.as_table_mut() else {
            return;
        };
        at = inner;
    }
    at.insert(last.clone(), value);
}

fn remove_at(mut item: &mut toml_edit::Item, path: &[census::Segment]) {
    use census::Segment;

    let Some((Segment::Key(key), parents)) = path.split_last() else {
        return;
    };
    for segment in parents {
        let next = match segment {
            Segment::Key(name) => item.get_mut(name.as_str()),
            Segment::Index(index) => item.get_mut(*index),
        };
        let Some(next) = next else {
            return;
        };
        item = next;
    }
    if let Some(table) = item.as_table_like_mut() {
        table.remove(key);
    }
}

/// `rwv.toml` holds keys it does not take, and nothing else keeps it from
/// loading. Each is a typo, or written by a newer rwv; `rwv doctor --fix
/// --drop-unknown-keys` removes them, keeping the checkout as a restore point
/// first, and the verb that writes what each was meant to say is named beside
/// it.
#[derive(Debug)]
pub struct UnknownManifestKeys {
    pub keys: Vec<UnknownKey>,
    /// The file it was read from; none for text that was not read from one.
    pub path: Option<PathBuf>,
}

/// The line `rwv status` and `rwv doctor` print for an `ignore-if-unknown`
/// entry naming `key`, a key this release reads.
pub fn listed_known_line(entry: &str, key: &str) -> String {
    format!(
        "`{}` lists \"{entry}\", which names `{key}`, a key rwv {} reads: a release that reads the \
         list ignores it, so the next write of {} removes the entry",
        ignore_list::KEY,
        env!("CARGO_PKG_VERSION"),
        Manifest::FILE_NAME
    )
}

/// What the refusal of a key this binary does not know says of a file a newer
/// release may have written: the remedy is this one's upgrade.
pub fn written_by_a_newer_rwv() -> String {
    format!(
        "written by a newer rwv than this one ({}): upgrade, as \"Upgrade to a new rwv on an \
         existing weave\" says",
        env!("CARGO_PKG_VERSION")
    )
}

/// Why an `rwv.lock` does not load when its only defect is a field or a value
/// this rwv does not know: another release wrote it, and this one cannot
/// recompute what it does not read.
#[derive(Debug)]
pub struct NewerRwvLock(pub String);

impl fmt::Display for NewerRwvLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What a parse failure says when its cause is a value this binary has no
/// spelling for: serde's unknown-variant text, a role or a patch mode that
/// names no variant. The retired role spelling has its own migration sentence
/// and is not one a newer release wrote.
fn unknown_value_remedy(file: &str, cause: &str) -> Option<String> {
    let unknown = cause.contains("unknown variant")
        || cause.contains("is not a recognized role")
        || cause.contains("unknown patch mode");
    (unknown && !cause.contains(&Role::legacy_spelling_hint())).then(|| {
        format!(
            "{file} holds a value this rwv does not know: a typo, or {}",
            written_by_a_newer_rwv()
        )
    })
}

impl UnknownManifestKeys {
    /// One line per key: where it stood, and the verb that writes what it
    /// meant, where one does.
    pub fn listing(&self) -> Vec<String> {
        self.keys
            .iter()
            .map(|key| match (key.setter(), key.nearest()) {
                (Some(setter), _) => format!("{}: once it is removed, `{setter}`", key.located()),
                (None, Some(nearest)) => format!("{}: did you mean `{nearest}`?", key.located()),
                (None, None) => key.located(),
            })
            .chain(std::iter::once(format!(
                "each is a typo, or {}",
                written_by_a_newer_rwv()
            )))
            .collect()
    }
}

impl fmt::Display for UnknownManifestKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(path) = &self.path {
            write!(
                f,
                "failed to parse {} at {}: ",
                Manifest::FILE_NAME,
                path.display()
            )?;
        }
        write!(
            f,
            "{} takes no {}: a typo, or {}; `rwv doctor --fix --drop-unknown-keys` removes it, \
             keeping the checkout as a restore point",
            Manifest::FILE_NAME,
            self.keys
                .iter()
                .map(|key| match key.nearest() {
                    Some(nearest) => format!("{} (did you mean `{nearest}`?)", key.located()),
                    None => key.located(),
                })
                .collect::<Vec<_>>()
                .join(", "),
            written_by_a_newer_rwv()
        )?;
        let setters: Vec<String> = self.keys.iter().filter_map(UnknownKey::setter).collect();
        if !setters.is_empty() {
            write!(
                f,
                ", then {} writes what was meant",
                setters
                    .iter()
                    .map(|s| format!("`{s}`"))
                    .collect::<Vec<_>>()
                    .join(" and ")
            )?;
        }
        Ok(())
    }
}

impl std::error::Error for UnknownManifestKeys {}

/// `content` with every pre-schema member-entry key rewritten in place, its
/// comments and order kept: `version` becomes `branch`, `submodules = "skip"`
/// becomes `recurse-submodules = false`, and `submodules = "local"`, which is
/// what an absent `recurse-submodules` means, is dropped. `None` when it names
/// none.
pub fn rewrite_pre_schema_keys(content: &str) -> Result<Option<String>, PreSchemaRewriteError> {
    use toml_edit::{DocumentMut, Item, Key, Value};

    let mut document: DocumentMut = content
        .parse()
        .map_err(|e: toml_edit::TomlError| PreSchemaRewriteError::NotToml(format!("{e:#}")))?;
    let mut rewrote = remove_retired_keys(&mut document);
    let Some(members) = document
        .get_mut("repositories")
        .and_then(Item::as_table_like_mut)
    else {
        return Ok(rewrote.then(|| document.to_string()));
    };
    for (member, entry) in members.iter_mut() {
        let Some(entry) = entry.as_table_like_mut() else {
            continue;
        };
        let member = member.get().to_owned();
        let names: Vec<String> = entry.iter().map(|(name, _)| name.to_owned()).collect();
        if !names
            .iter()
            .any(|name| PRE_SCHEMA_KEYS.iter().any(|(old, _)| old == name))
        {
            continue;
        }
        for (old, new) in PRE_SCHEMA_KEYS {
            if names.iter().any(|n| n == old) && names.iter().any(|n| n == new) {
                return Err(PreSchemaRewriteError::BothSpellings { member, key: old });
            }
        }
        let mut kept: Vec<(Key, Item)> = Vec::with_capacity(names.len());
        for name in &names {
            let (key, item) = entry
                .get_key_value(name)
                .map(|(key, item)| (key.clone(), item.clone()))
                .expect("a name just listed from the table is in it");
            kept.push((key, item));
        }
        entry.clear();
        for (key, item) in kept {
            match key.get() {
                "version" => {
                    let renamed = Key::new("branch").with_leaf_decor(key.leaf_decor().clone());
                    entry.entry_format(&renamed).or_insert(item);
                }
                "submodules" => match item.as_str() {
                    Some("local") => {}
                    Some("skip") => {
                        let mut value = Value::from(false);
                        if let Some(old) = item.as_value() {
                            *value.decor_mut() = old.decor().clone();
                        }
                        let renamed = Key::new("recurse-submodules")
                            .with_leaf_decor(key.leaf_decor().clone());
                        entry.entry_format(&renamed).or_insert(Item::Value(value));
                    }
                    _ => {
                        return Err(PreSchemaRewriteError::UnknownValue {
                            member,
                            value: item.to_string().trim().to_owned(),
                        })
                    }
                },
                _ => {
                    entry.entry_format(&key).or_insert(item);
                }
            }
        }
        rewrote = true;
    }
    Ok(rewrote.then(|| document.to_string()))
}

// ---------------------------------------------------------------------------
// Integration config — per-integration overrides in `rwv.toml`
// ---------------------------------------------------------------------------

/// Whether an `[integrations.<name>]` table turns its integration on, off, or
/// leaves the choice to the integration. `resolve` is the only way to a bool.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Enablement {
    #[default]
    Default,
    On,
    Off,
}

impl<'de> Deserialize<'de> for Enablement {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OnOrOff;

        impl serde::de::Visitor<'_> for OnOrOff {
            type Value = Enablement;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("`true` or `false`")
            }

            fn visit_bool<E: serde::de::Error>(self, on: bool) -> Result<Enablement, E> {
                Ok(if on { Enablement::On } else { Enablement::Off })
            }
        }

        deserializer.deserialize_bool(OnOrOff)
    }
}

impl Enablement {
    pub(crate) fn resolve(self, integration: &dyn Integration) -> bool {
        match self {
            Enablement::Default => integration.default_enabled(),
            Enablement::On => true,
            Enablement::Off => false,
        }
    }
}

/// Per-integration configuration from the `[integrations]` table.
///
/// The framework reads two keys, `enabled` into an `Enablement` and `install`
/// into whether the integration's install hook runs. Every other key stays a
/// raw TOML table so each integration can define its own typed settings struct
/// without polluting a shared flat struct.
#[derive(Debug, Clone, Default)]
pub struct IntegrationConfig {
    enablement: Enablement,
    install: Option<bool>,
    settings: toml::Table,
}

impl Serialize for IntegrationConfig {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut table = self.settings.clone();
        let stated = match self.enablement {
            Enablement::Default => None,
            Enablement::On => Some(true),
            Enablement::Off => Some(false),
        };
        if let Some(on) = stated {
            table.insert(Self::ENABLED_KEY.to_string(), toml::Value::Boolean(on));
        }
        if let Some(install) = self.install {
            table.insert(Self::INSTALL_KEY.to_string(), toml::Value::Boolean(install));
        }
        table.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for IntegrationConfig {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut settings = toml::Table::deserialize(deserializer)?;
        let enablement = match settings.remove(Self::ENABLED_KEY) {
            None => Enablement::Default,
            Some(value) => Enablement::deserialize(value).map_err(serde::de::Error::custom)?,
        };
        let install = match settings.remove(Self::INSTALL_KEY) {
            None => None,
            Some(toml::Value::Boolean(install)) => Some(install),
            Some(other) => {
                return Err(serde::de::Error::custom(format!(
                    "`{}` must be `true` or `false`, not `{other}`",
                    Self::INSTALL_KEY
                )))
            }
        };
        Ok(Self {
            enablement,
            install,
            settings,
        })
    }
}

impl IntegrationConfig {
    pub(crate) const ENABLED_KEY: &'static str = "enabled";
    pub(crate) const INSTALL_KEY: &'static str = "install";

    /// The framework's keys an `[integrations.<name>]` table accepts:
    /// `install` only where the integration has an install hook to switch.
    pub(crate) fn framework_keys(has_install_hook: bool) -> &'static [&'static str] {
        match has_install_hook {
            true => &[Self::ENABLED_KEY, Self::INSTALL_KEY],
            false => &[Self::ENABLED_KEY],
        }
    }

    pub(crate) fn enablement(&self) -> Enablement {
        self.enablement
    }

    /// Whether the integration's install hook may run; true unless the table
    /// says `install = false`.
    pub(crate) fn installs(&self) -> bool {
        self.install.unwrap_or(true)
    }

    /// Parse integration-specific settings into a typed struct.
    ///
    /// Returns `Err` if the table cannot be deserialized into `T` so that
    /// callers can surface the parse error rather than silently falling back
    /// to a default.
    pub fn settings<T: serde::de::DeserializeOwned>(&self) -> Result<T, toml::de::Error> {
        toml::Value::Table(self.settings.clone())
            .try_into()
            .map_err(|e: toml::de::Error| {
                match unknown_value_remedy(Manifest::FILE_NAME, &format!("{e:#}")) {
                    Some(remedy) => serde::de::Error::custom(format!("{}; {remedy}", e.message())),
                    None => e,
                }
            })
    }

    /// Convenience constructor: parse an `IntegrationConfig` from a TOML string.
    ///
    /// Useful in tests where you want to supply inline TOML rather than
    /// constructing a [`toml::Table`] by hand.
    ///
    /// # Panics
    /// Panics if the TOML is invalid or does not represent a table.
    pub fn from_toml(toml_str: &str) -> Self {
        toml::from_str(toml_str).expect("IntegrationConfig::from_toml: invalid TOML")
    }
}

// ---------------------------------------------------------------------------
// CargoWorkspaceConfig + MemberSpec — cargo-workspace integration settings
// ---------------------------------------------------------------------------

/// Sub-path specification for a single repo's contribution to the
/// weave-level Cargo workspace.
///
/// Repos listed in `CargoWorkspaceConfig::members` skip the root-as-member
/// auto-behavior and instead emit one member path per entry in `include` minus
/// `exclude`.
///
/// ## `include` default
///
/// An empty `include` means **no members from this repo** — the repo's root is
/// skipped and no sub-paths are added. This is the conservative default.
/// Operators must list every contributing sub-package explicitly. This matches
/// the rvtty scenario where the desired member list is
/// `[daemon, client, common]` — an absent include should never silently emit
/// an unintended root member.
///
/// ## `exclude`
///
/// Sub-paths listed here are removed from the effective include set. Useful
/// for omitting a sibling workspace directory (e.g. `workspace/`) from an
/// otherwise fully-listed include. Entries that do not appear in `include` are
/// silently ignored.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MemberSpec {
    /// Sub-paths under the repo root to add as workspace members.
    /// e.g. `["daemon", "client", "common"]`
    /// Empty → no members contributed by this repo.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include: Vec<String>,

    /// Sub-paths to remove from the effective include set.
    /// e.g. `["workspace"]` to skip a sibling-workspace directory.
    /// Entries not in `include` are silently ignored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
}

/// Per-integration configuration for the cargo-workspace integration.
///
/// Deserialized from the `integrations.cargo-workspace:` block in `rwv.toml`
/// via `IntegrationConfig::settings::<CargoWorkspaceConfig>()`.
///
/// ## Design decisions locked in this type
///
/// **(a) Members sub-path config** — a repo listed in `members` contributes
/// the sub-paths from its `MemberSpec::include` list (minus `exclude`) instead
/// of its root.  Repos not in `members` keep the current root-as-member auto
/// behavior.
///
/// **(b) Merge-preserve scope** — rwv owns only `[workspace].members`,
/// `[workspace].resolver`, and (behind `workspace_package: true`)
/// `[workspace.package]`.  All other tables — `[profile.*]`,
/// `[workspace.dependencies]`, `[workspace.lints.*]`, `[workspace.metadata.*]`,
/// `[patch.*]` — are user policy and are never written or stripped by rwv.
///
/// **(c) Cross-repo path deps / publishability** — `patch: off` (default)
/// means all internal crates use committed relative `path=` deps. Two opt-in
/// modes let rwv generate `[patch]` entries:
///
/// - `patch: committed-paths` — mirrors committed cross-member path deps
///   into `[patch.crates-io]` (the pre-2026 behavior; also accepted as
///   `patch: true` for backward compat).
/// - `patch: derived` — matches each member's **registry** deps by crate
///   name against the member-path→package-name index and emits patch
///   entries directly. Sovereign members (publishable repos, `dependency`
///   / `fork` roles) get live in-weave sources without committing anything
///   weave-relative. Includes `reference`-role repos in the patchable
///   index (their symlinked directories keep logical paths). Git-source deps
///   emit `[patch."<url>"]` entries keyed by the dep's git URL rather than
///   by crates-io.
///
/// There is **no per-crate auto-detection**: rwv never reads or infers
/// `[package].publish` from member manifests.
///
/// **(d) Nested-workspace hard error** — repos with a `[workspace]` at their
/// root remain a hard activation error unless opted out via `exclude` or
/// listed under `members` (where the root is exempt from the workspace-check
/// because the sub-packages, not the root, are the declared members).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CargoWorkspaceConfig {
    /// Repo paths to exclude from the workspace entirely.
    ///
    /// Used as an escape hatch for repos with their own `[workspace]`
    /// declaration that cannot legally be nested.  Opted-out repos are
    /// surfaced as `# excluded: <path> (opted out)` comments in the
    /// generated file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,

    /// Per-repo member spec.
    ///
    /// When a repo path appears here, its root is **not** auto-treated as a
    /// workspace member.  Instead, members are emitted from
    /// `MemberSpec::include` minus `MemberSpec::exclude`.  Repos absent from
    /// this map keep the current root-as-member auto-behavior.
    ///
    /// Key format: repo path string as it appears in `rwv.toml`
    /// (e.g. `"github/cwalv/rvtty"`).
    ///
    /// Example:
    /// ```toml
    /// [integrations.cargo-workspace.members."github/cwalv/rvtty"]
    /// include = ["daemon", "client", "common"]
    /// exclude = ["fuzz"]
    /// ```
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub members: BTreeMap<String, MemberSpec>,

    /// Cross-repo `[patch]` generation mode. Three shapes:
    ///
    /// - `PatchMode::Off` (the default; also accepted as `patch: false`):
    ///   rwv writes no `[patch]` entries. All internal crates use committed
    ///   relative `path=` dependencies.
    /// - `PatchMode::CommittedPaths` (also accepted as `patch: true`, the
    ///   pre-2026 shape): rwv mirrors each member's committed cross-member
    ///   path deps into `[patch.crates-io]` at the weave-root Cargo.toml.
    ///   The mirror keys off `path=` in member manifests.
    /// - `PatchMode::Derived`: rwv scans each member's **registry** deps
    ///   (`foo = "1.0"`, `foo = { version = "1.0" }`, `foo.workspace = true`)
    ///   and, when the crate name matches an in-weave package, emits a
    ///   patch entry. Sovereign members that declare `beads-core = "0.3"`
    ///   get patched to the in-weave fork without committing anything
    ///   weave-relative. Git-source deps produce `[patch."<url>"]` entries.
    ///   Version-incompatible in-weave crates are skipped (with a warning);
    ///   member `.cargo/config.toml` shadowing is surfaced at generation
    ///   time (see `CargoWorkspace::scan_patch_shadowing`).
    ///
    /// This is an **operator-selected** flag — rwv never auto-detects
    /// publishability from member `[package].publish` fields.
    /// The mode applies to the *entire weave*; there is no per-crate
    /// granularity.
    ///
    /// **Tier boundary** (documented, not asserted): under `derived`, a
    /// member depending on an *unpublished* crate name resolves only inside
    /// the weave — standalone the member fails with "no matching package".
    /// This is the tier boundary between fully-sovereign members and
    /// weave-native ones. Not a bug; document it where operators pick the
    /// mode.
    #[serde(default, skip_serializing_if = "PatchMode::is_off")]
    pub patch: PatchMode,

    /// **Where** rwv emits its `[patch.*]` entries. Orthogonal to
    /// [`Self::patch`] (which decides *what* patches to compute).
    ///
    /// - `PatchSurface::Manifest` (default): entries land in the managed
    ///   weave-root `Cargo.toml` under `[patch.*]`. Zero migration for
    ///   pre-2026 workspaces. Reaches every builder that consumes the
    ///   workspace manifest, but **cannot** reach nested-workspace member
    ///   builds (cargo hard-errors on nested workspace members; they opt
    ///   out of the weave workspace, and manifest `[patch]` is
    ///   workspace-scoped).
    /// - `PatchSurface::CargoConfig`: entries land in a generated
    ///   `.cargo/config.toml` alongside the managed `Cargo.toml`
    ///   (project dir; symlinked to the weave root). Config-level `[patch]`
    ///   is discovered *upward* from cwd, so nested-workspace opt-outs
    ///   (rvtty, mcp_agent_mail_rust — repos with their own `[workspace]`
    ///   root that cargo refuses to nest) *do* see the weave's patches
    ///   when built from inside their directory. This is the
    ///   nesting-immune surface.
    ///
    /// Enforced structurally as an enum — not two booleans — because
    /// emitting the same `[patch.<reg>].<crate>` key on *both* surfaces
    /// simultaneously is a cargo error (config-level `[patch]` shadows
    /// manifest `[patch]`, cargo warns about the manifest entry being
    /// unused, but a genuine key duplication with divergent paths would
    /// produce contradictory resolution). The enum makes the choice
    /// singular by construction.
    ///
    /// **Ignored when `patch == PatchMode::Off`** — there are no entries
    /// to route, so the surface choice is moot. The default (Manifest)
    /// stays inert.
    ///
    /// Caveat (documented in
    /// `docs/reference/integrations/cargo-workspace.md`): under
    /// `CargoConfig`, a member's own `.cargo/config.toml` `[patch.*]` key
    /// silently shadows the weave-level entry via cargo's
    /// closest-config-wins-per-key rule. Same shadowing surface as the
    /// existing `scan_patch_shadowing` observability axis;
    /// under `CargoConfig` the check remains equally load-bearing.
    #[serde(
        default,
        rename = "patch-surface",
        skip_serializing_if = "PatchSurface::is_manifest"
    )]
    pub patch_surface: PatchSurface,

    /// When `true`, rwv writes `[workspace.package]` from the project-level
    /// metadata declared in `rwv.toml` (`project.license`, `project.authors`,
    /// etc.).  When `false` (default), `[workspace.package]` is left entirely
    /// to the user.
    ///
    /// Useful for single-product weaves where multiple publishable crates
    /// share project identity.  Not useful for multi-product weaves
    /// (cargo's `[workspace.package]` is workspace-wide with no per-member
    /// override) or for weaves of internal-only `publish = false` crates.
    #[serde(
        default,
        rename = "workspace-package",
        skip_serializing_if = "is_false"
    )]
    pub workspace_package: bool,

    /// Compiler-wrapper binary to route the weave's cargo builds through,
    /// when the host has it. At each activation/materialization the named
    /// binary is looked up on `PATH`: present, rwv writes a marked
    /// `[build] rustc-wrapper` key into the generated `.cargo/config.toml`;
    /// absent, the key is omitted and a previously-written one is stripped,
    /// so the file converges to each host at each materialization. The
    /// conditionality is the point — cargo hard-errors on a wrapper it
    /// cannot spawn, so an unconditionally committed key breaks every
    /// machine without the tool. `sccache` is the intended value; any
    /// binary name works.
    #[serde(
        default,
        rename = "rustc-wrapper",
        skip_serializing_if = "Option::is_none"
    )]
    pub rustc_wrapper: Option<String>,

    /// The install hook installs only what `Cargo.lock` records
    /// (`cargo fetch --locked`) and never writes the lock.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub locked: bool,
}

fn is_false(b: &bool) -> bool {
    !b
}

/// Cross-repo `[patch]` generation mode for the cargo-workspace integration.
///
/// See [`CargoWorkspaceConfig::patch`] for the semantics of each variant.
///
/// ## Backward-compatible serialization
///
/// The wire format accepts both the string spellings (`off`, `committed-paths`,
/// `derived`) and the pre-2026 boolean shape (`false` → `Off`,
/// `true` → `CommittedPaths`) via a hand-written [`serde::Deserialize`]
/// impl. Existing manifests with `patch: true` / `patch: false` keep parsing
/// unchanged — no `rwv doctor --fix` migration machinery is needed
/// (backward-compat at the parse level only).
///
/// Serialization goes out in the string form (`off` / `committed-paths` /
/// `derived`) so operators who write config back out via `--json` or a
/// round-trip see the modern spelling.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PatchMode {
    /// No rwv-generated `[patch]` entries. Committed relative `path=` deps
    /// are the only cross-repo mechanism.
    #[default]
    Off,
    /// Mirror each member's committed cross-member `path=` deps into
    /// `[patch.crates-io]` at the weave-root `Cargo.toml`. Pre-2026 behavior.
    /// Accepted as `patch: true` for wire-format back-compat.
    CommittedPaths,
    /// Match each member's registry/git deps by name against the in-weave
    /// package-name index and emit `[patch.crates-io].<name>` (registry) or
    /// `[patch."<git-url>"].<name>` (git-source) entries.
    Derived,
}

impl PatchMode {
    /// True if this mode does not write any `[patch]` entries.
    /// Convenience predicate for `#[serde(skip_serializing_if)]`.
    pub fn is_off(&self) -> bool {
        matches!(self, PatchMode::Off)
    }

    /// True if this mode emits any `[patch]` entries (either mirror or
    /// derived). Used at activation time to gate the patch-emit branch.
    pub fn emits_patches(&self) -> bool {
        !self.is_off()
    }
}

impl<'de> Deserialize<'de> for PatchMode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        // Untagged over (bool | string) via a visitor: this keeps the
        // wire-format back-compat with `patch: true` / `patch: false` while
        // adding the modern string spellings. A dedicated visitor is
        // clearer than #[serde(untagged)] on a wrapper because it lets us
        // reject unknown strings with a targeted error (typo detection).
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = PatchMode;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                write!(
                    f,
                    "boolean (`true`/`false`) or one of \
                     \"off\", \"committed-paths\", \"derived\""
                )
            }

            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(if v {
                    PatchMode::CommittedPaths
                } else {
                    PatchMode::Off
                })
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                match v {
                    "off" => Ok(PatchMode::Off),
                    "committed-paths" => Ok(PatchMode::CommittedPaths),
                    "derived" => Ok(PatchMode::Derived),
                    other => Err(E::custom(format!(
                        "unknown patch mode `{other}` (expected `off`, \
                         `committed-paths`, `derived`, or a boolean)"
                    ))),
                }
            }

            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                self.visit_str(&v)
            }
        }
        deserializer.deserialize_any(V)
    }
}

/// Where rwv emits its `[patch.*]` entries.
///
/// See [`CargoWorkspaceConfig::patch_surface`] for full semantics. The two
/// values are:
///
/// - `Manifest`: `[patch.*]` lands in the managed weave-root `Cargo.toml`.
///   Pre-2026 behavior; default.
/// - `CargoConfig`: `[patch.*]` lands in a generated
///   `.cargo/config.toml` alongside `Cargo.toml`. Reaches nested-workspace
///   opt-outs via cargo's upward config discovery.
///
/// Two surfaces at once is structurally impossible (enum, not two booleans)
/// because emitting the same patch key on both surfaces would be a
/// double-patch — config-level `[patch]` takes precedence over manifest-
/// level `[patch]` in cargo's resolution, but keeping both would drift
/// silently and confuse the strip pass. One surface at a time is the
/// invariant this type enforces.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PatchSurface {
    /// Patch entries land in the managed weave-root `Cargo.toml`.
    #[default]
    Manifest,
    /// Patch entries land in a generated `.cargo/config.toml`
    /// alongside the managed `Cargo.toml`. Reaches nested-workspace
    /// opt-outs via upward config discovery.
    CargoConfig,
}

impl PatchSurface {
    /// True if the surface is the default (`Manifest`). Convenience for
    /// `#[serde(skip_serializing_if)]`.
    pub fn is_manifest(&self) -> bool {
        matches!(self, PatchSurface::Manifest)
    }

    /// True if the surface is the generated `.cargo/config.toml`.
    pub fn is_cargo_config(&self) -> bool {
        matches!(self, PatchSurface::CargoConfig)
    }
}

// ---------------------------------------------------------------------------
// GoWorkConfig — go-work integration settings
// ---------------------------------------------------------------------------

/// Per-integration configuration for the go-work integration.
///
/// Deserialized from the `integrations.go-work:` block in `rwv.toml`
/// via `IntegrationConfig::settings::<GoWorkConfig>()`.
///
/// All fields are optional with sensible defaults so the integration works
/// with an absent config block (the common case).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GoWorkConfig {
    /// Explicit go version to write into the `go` directive of `go.work`.
    ///
    /// When `Some`, the fallback hand-edit path writes `go <version>` into
    /// the file (replacing any existing `go` line); the primary `go work edit`
    /// path passes `-go=<version>` to the tool.
    ///
    /// When `None` (default), the go line in an existing `go.work` is
    /// **never touched** by the fallback path — the operator's hand-authored
    /// version is preserved.  This fixes the bug where the old code would
    /// unconditionally downgrade a user's `go 1.26` to the computed maximum
    /// across member go.mod files.
    ///
    /// Written `go-version`, hyphenated to match the manifest's key style.
    #[serde(
        default,
        rename = "go-version",
        skip_serializing_if = "Option::is_none"
    )]
    pub go_version: Option<String>,
}

/// The settings of an integration whose install hook writes a lockfile and
/// reads nothing else: npm-workspaces, pnpm-workspaces and uv-workspace.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LockedInstallConfig {
    /// The install hook installs only what the lockfile records and never
    /// writes it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub locked: bool,
}

// ---------------------------------------------------------------------------
// WorkweaveConfig — artifact handling for workweaves
// ---------------------------------------------------------------------------

/// Configuration for workweave artifact handling.
/// Declares which gitignored artifacts should be copied or linked
/// when creating a workweave.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkweaveConfig {
    /// Paths to symlink from workweave to primary (shared state).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub link: Vec<String>,

    /// Paths to copy from primary to workweave (local config).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copy: Vec<String>,

    /// Paths at a workweave's root that deleting the workweave may remove
    /// without asking, though rwv did not make them (`rwv workweave
    /// set-disposable`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disposable: Vec<String>,
}

// ---------------------------------------------------------------------------
// Manifest — the parsed `rwv.toml`
// ---------------------------------------------------------------------------

/// Return the element of `candidates` closest (by edit distance) to
/// `unknown`, or `None` when no element is within the threshold.
///
/// The threshold is `max(1, unknown.len() / 2)` to catch common typos
/// including transpositions, missing/extra characters, and single-character
/// substitutions.  This is intentionally simple — no external dependency,
/// no Unicode normalization; ASCII comparison is sufficient for TOML keys.
fn nearest_key<'a>(unknown: &str, candidates: &[&'a str]) -> Option<&'a str> {
    /// Optimal String Alignment (OSA) distance — like Levenshtein but also
    /// counts adjacent transpositions as a single edit.  Strictly speaking
    /// OSA is not a true metric (the triangle inequality does not hold), but
    /// for short, human-typed keys the practical difference from full
    /// Damerau-Levenshtein is negligible and OSA is much simpler to
    /// implement without an external dependency.
    fn osa_distance(a: &str, b: &str) -> usize {
        let a = a.as_bytes();
        let b = b.as_bytes();
        if a.is_empty() {
            return b.len();
        }
        if b.is_empty() {
            return a.len();
        }
        // d[i][j] = OSA distance between a[..i] and b[..j].
        // We keep three rows: two-back (`prev2`), one-back (`prev`), current.
        let width = b.len() + 1;
        let mut prev2 = vec![0usize; width];
        let mut prev: Vec<usize> = (0..width).collect();
        let mut curr = vec![0usize; width];

        for (i, &ca) in a.iter().enumerate() {
            curr[0] = i + 1;
            for (j, &cb) in b.iter().enumerate() {
                let cost = if ca == cb { 0 } else { 1 };
                curr[j + 1] = (prev[j + 1] + 1) // deletion
                    .min(curr[j] + 1) // insertion
                    .min(prev[j] + cost); // substitution
                                          // Transposition: a[i-1]==b[j] && a[i]==b[j-1]
                if i > 0 && j > 0 && ca == b[j - 1] && a[i - 1] == cb {
                    curr[j + 1] = curr[j + 1].min(prev2[j - 1] + cost);
                }
            }
            // Rotate rows
            std::mem::swap(&mut prev2, &mut prev);
            std::mem::swap(&mut prev, &mut curr);
        }
        prev[b.len()]
    }

    // Threshold: accept matches within half the unknown key's length.
    // Min threshold is 1 so even a 1-char unknown gets a match on a known key
    // that differs by one edit.
    let threshold = (unknown.len() / 2).max(1);
    candidates
        .iter()
        .copied()
        .filter_map(|key| {
            let d = osa_distance(unknown, key);
            if d <= threshold {
                Some((d, key))
            } else {
                None
            }
        })
        .min_by_key(|(d, _)| *d)
        .map(|(_, key)| key)
}

/// A parsed `rwv.toml` file — the source of truth for a project's repos.
///
/// ## Accessor contract
///
/// Callers outside this module should use the accessor methods to traverse
/// the repository set rather than touching `repositories` directly:
///
/// - [`Manifest::iter_repo_paths`] — iterate over every [`RepoPath`] key.
/// - [`Manifest::get_entry`] — look up a single [`RepoEntry`] by path.
/// - [`Manifest::iter_entries`] — iterate over `(path, entry)` pairs.
/// - [`Manifest::len`] — number of repositories.
/// - [`Manifest::is_empty`] — true when there are no repositories.
/// - [`Manifest::contains_repo`] — test whether a path is present.
/// - [`Manifest::insert_repo`] / [`Manifest::remove_repo`] /
///   [`Manifest::retain_repos`] — mutate the repository set.
/// - [`Manifest::edit_file`] — write a change back to disk.
///
/// The `repositories` field is `pub(crate)`; external callers must use the
/// accessor methods above.
///
/// Only [`Manifest::from_toml_str`] reads one, and it refuses a key no table
/// takes, at any depth: a misspelling accepted as absent would leave an
/// operator believing a guarantee they do not have. `remote = "Self"` keeps
/// the derived reader off the `Deserialize` trait, so nothing reads one past
/// that refusal.
#[derive(Debug, Clone, Deserialize)]
#[serde(remote = "Self")]
pub struct Manifest {
    /// The top-level `history`: the project branch's, and every member's
    /// that has none of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<History>,
    pub(crate) repositories: BTreeMap<RepoPath, RepoEntry>,
    #[serde(default, deserialize_with = "deserialize_integrations")]
    pub integrations: BTreeMap<String, IntegrationConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workweave: Option<WorkweaveConfig>,
    #[serde(skip)]
    pub(crate) renamed: Vec<(RepoPath, RepoPath)>,
    #[serde(
        default,
        rename = "ignore-if-unknown",
        deserialize_with = "deserialize_ignore_list"
    )]
    pub(crate) ignore_if_unknown: Vec<ignore_list::Pattern>,
    /// The keys `ignore-if-unknown` names that this release does not know,
    /// read as absent.
    #[serde(skip)]
    pub(crate) ignored: Vec<UnknownKey>,
    #[serde(skip)]
    pub(crate) listed_known: Vec<(String, String)>,
}

fn deserialize_ignore_list<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<ignore_list::Pattern>, D::Error> {
    Vec::<String>::deserialize(deserializer)?
        .iter()
        .map(|entry| ignore_list::Pattern::parse(entry).map_err(serde::de::Error::custom))
        .collect()
}

/// One built-in integration's `[integrations.<name>]` framework keys.
struct IntegrationKeys {
    name: String,
    has_install_hook: bool,
}

/// Read `[integrations]`. A table no built-in integration is named by, and a
/// key the named integration does not read, are passed over here and refused
/// by [`Manifest::from_toml_str`], which reads each table's settings through
/// its integration's [`crate::integration::SettingsSchema`].
fn deserialize_integrations<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, IntegrationConfig>, D::Error> {
    let vocabulary: Vec<IntegrationKeys> = crate::integrations::builtin_integrations()
        .iter()
        .map(|integration| IntegrationKeys {
            name: integration.name().to_string(),
            has_install_hook: integration.has_install_hook(),
        })
        .collect();
    deserializer.deserialize_map(IntegrationsVisitor(&vocabulary))
}

struct IntegrationsVisitor<'a>(&'a [IntegrationKeys]);

impl<'de, 'a> serde::de::Visitor<'de> for IntegrationsVisitor<'a> {
    type Value = BTreeMap<String, IntegrationConfig>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a table of integration tables")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut integrations = BTreeMap::new();
        while let Some(name) = map.next_key::<String>()? {
            match self.0.iter().find(|i| i.name == name) {
                Some(integration) => {
                    let config = map.next_value_seed(IntegrationTableSeed(integration))?;
                    integrations.insert(name, config);
                }
                None => {
                    map.next_value::<serde::de::IgnoredAny>()?;
                }
            }
        }
        Ok(integrations)
    }
}

struct IntegrationTableSeed<'a>(&'a IntegrationKeys);

impl<'de, 'a> serde::de::DeserializeSeed<'de> for IntegrationTableSeed<'a> {
    type Value = IntegrationConfig;

    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de, 'a> serde::de::Visitor<'de> for IntegrationTableSeed<'a> {
    type Value = IntegrationConfig;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "the `[integrations.{}]` table", self.0.name)
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut config = IntegrationConfig::default();
        while let Some(key) = map.next_key::<String>()? {
            if key == IntegrationConfig::ENABLED_KEY {
                config.enablement = map.next_value_seed(EnablementSeed(&self.0.name))?;
            } else if key == IntegrationConfig::INSTALL_KEY && self.0.has_install_hook {
                config.install = Some(map.next_value_seed(InstallSeed(&self.0.name))?);
            } else {
                let value: toml::Value = map.next_value()?;
                config.settings.insert(key, value);
            }
        }
        Ok(config)
    }
}

/// Reads an `enabled` value so a refusal is raised while the value is read,
/// which is what locates it at that value, and names the table it sits in.
struct EnablementSeed<'a>(&'a str);

impl<'de, 'a> serde::de::DeserializeSeed<'de> for EnablementSeed<'a> {
    type Value = Enablement;

    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        Enablement::deserialize(deserializer).map_err(|e| {
            serde::de::Error::custom(format!(
                "`{}` in `[integrations.{}]`: {e:#}",
                IntegrationConfig::ENABLED_KEY,
                self.0
            ))
        })
    }
}

struct InstallSeed<'a>(&'a str);

impl<'de, 'a> serde::de::DeserializeSeed<'de> for InstallSeed<'a> {
    type Value = bool;

    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        bool::deserialize(deserializer).map_err(|e| {
            serde::de::Error::custom(format!(
                "`{}` in `[integrations.{}]`: {e:#}",
                IntegrationConfig::INSTALL_KEY,
                self.0
            ))
        })
    }
}

/// The keys `rwv.toml` does not take, each where it stands, read off what the
/// deserializer passed over in `document`: every table, the settings of each
/// `[integrations.<name>]` read through its integration's settings type
/// included. A value of the wrong type stops the read where it stands, so a
/// key past it is not found until the value is corrected.
fn unknown_keys(content: &str, document: &toml::Table) -> Vec<UnknownKey> {
    use census::{Census, Segment, Walk};

    let census = std::cell::RefCell::new(Census::default());
    let whole = Walk::new(toml::Value::Table(document.clone()), Vec::new(), &census);
    let Ok(manifest) = Manifest::deserialize(whole) else {
        return Vec::new();
    };
    let builtin = crate::integrations::builtin_integrations();
    for (name, config) in &manifest.integrations {
        if let Some(integration) = builtin.iter().find(|i| i.name() == name) {
            let settings = Walk::new(
                toml::Value::Table(config.settings.clone()),
                vec![
                    Segment::Key("integrations".to_owned()),
                    Segment::Key(name.clone()),
                ],
                &census,
            );
            let _ = integration.settings_schema().read(settings);
        }
    }
    let census = census.into_inner();
    let spans = toml_edit::ImDocument::parse(content).ok();
    census
        .ignored
        .into_iter()
        .map(|path| UnknownKey::at(path, &census.fields, document, spans.as_ref()))
        .collect()
}

impl Manifest {
    /// The manifest's name inside a project directory.
    ///
    /// Public because operators type this name, `.gitattributes` entries
    /// carry it and documentation quotes it — it is an interface, not an
    /// implementation detail to be hidden. The constant exists so it is
    /// spelled once rather than re-typed at every path join.
    pub const FILE_NAME: &'static str = "rwv.toml";

    /// The name the manifest had before it became TOML.
    ///
    /// Nothing parses a file under this name. It exists so a project
    /// directory still holding one is refused by name rather than reported as
    /// having no manifest at all — see [`Self::legacy_format_refusal`].
    pub const LEGACY_FILE_NAME: &'static str = "rwv.yaml";

    /// The manifest text a project starts life with.
    pub const SKELETON: &'static str =
        "# Repoweave manifest — run `rwv member add <url> --role <role>` to add repos.\n[repositories]\n";

    /// Iterate over every [`RepoPath`] in the manifest, in sorted order.
    ///
    /// This is the preferred accessor for callers that only need keys;
    /// use [`iter_entries`][Self::iter_entries] when you also need the
    /// corresponding [`RepoEntry`].
    pub fn iter_repo_paths(&self) -> impl Iterator<Item = &RepoPath> {
        self.repositories.keys()
    }

    /// The `history` that governs `member`: its own, else the top-level one.
    /// `None` is unset. A member the manifest does not list follows the
    /// top level.
    pub fn history_for(&self, member: &RepoPath) -> Option<History> {
        self.get_entry(member)
            .and_then(|entry| entry.history)
            .or(self.history)
    }

    /// Look up a single [`RepoEntry`] by its [`RepoPath`].
    ///
    /// Returns `None` when the path is not present in the manifest.
    pub fn get_entry(&self, path: &RepoPath) -> Option<&RepoEntry> {
        self.repositories.get(path)
    }

    /// Iterate over `(path, entry)` pairs in the manifest, in sorted order.
    ///
    /// Use this when you need both the key and the value; prefer
    /// [`iter_repo_paths`][Self::iter_repo_paths] when only the path is
    /// needed, and [`get_entry`][Self::get_entry] for random access.
    pub fn iter_entries(&self) -> impl Iterator<Item = (&RepoPath, &RepoEntry)> {
        self.repositories.iter()
    }

    /// Return the number of repositories in the manifest.
    ///
    /// Equivalent to `manifest.repositories.len()` but avoids direct field
    /// access. Prefer this over touching `repositories` directly.
    pub fn len(&self) -> usize {
        self.repositories.len()
    }

    /// Turn the integration `name` on or off, creating its table when the
    /// manifest has none.
    pub(crate) fn set_integration_enabled(&mut self, name: &str, on: bool) {
        self.integrations
            .entry(name.to_owned())
            .or_default()
            .enablement = if on { Enablement::On } else { Enablement::Off };
    }

    /// Whether the integration `name` states `enabled` in this manifest, and
    /// which way.
    pub(crate) fn integration_enablement(&self, name: &str) -> Enablement {
        self.integrations
            .get(name)
            .map_or(Enablement::Default, IntegrationConfig::enablement)
    }

    /// Write `key` of the integration `name`'s table, or with `None` remove it.
    pub(crate) fn set_integration_setting(
        &mut self,
        name: &str,
        key: &str,
        value: Option<toml::Value>,
    ) {
        match (key, value) {
            (IntegrationConfig::INSTALL_KEY, Some(toml::Value::Boolean(install))) => {
                self.integrations
                    .entry(name.to_owned())
                    .or_default()
                    .install = Some(install);
            }
            (IntegrationConfig::INSTALL_KEY, None) => {
                if let Some(config) = self.integrations.get_mut(name) {
                    config.install = None;
                }
            }
            (_, Some(value)) => {
                self.integrations
                    .entry(name.to_owned())
                    .or_default()
                    .settings
                    .insert(key.to_owned(), value);
            }
            (_, None) => {
                if let Some(config) = self.integrations.get_mut(name) {
                    config.settings.remove(key);
                }
            }
        }
    }

    /// The value the integration `name`'s table holds at `key`, if any.
    pub(crate) fn integration_setting(&self, name: &str, key: &str) -> Option<toml::Value> {
        let config = self.integrations.get(name)?;
        match key {
            IntegrationConfig::INSTALL_KEY => config.install.map(toml::Value::Boolean),
            _ => config.settings.get(key).cloned(),
        }
    }

    /// Return `true` if the manifest contains no repositories.
    ///
    /// Equivalent to `manifest.repositories.is_empty()` but avoids direct
    /// field access. Prefer this over touching `repositories` directly.
    pub fn is_empty(&self) -> bool {
        self.repositories.is_empty()
    }

    /// Return `true` if the manifest contains an entry for `path`.
    pub fn contains_repo(&self, path: &RepoPath) -> bool {
        self.repositories.contains_key(path)
    }

    /// Insert `entry` at `path`, returning whatever it displaced.
    pub fn insert_repo(&mut self, path: RepoPath, entry: RepoEntry) -> Option<RepoEntry> {
        self.repositories.insert(path, entry)
    }

    /// Move the entry at `from` to `to`; false, changing nothing, when there
    /// is none at `from` or one already at `to`. The file's writer moves the
    /// entry's text whole, so keys, comments and position it holds come along.
    pub fn rename_repo(&mut self, from: &RepoPath, to: RepoPath) -> bool {
        if !self.repositories.contains_key(from) || self.repositories.contains_key(&to) {
            return false;
        }
        if let Some(entry) = self.repositories.remove(from) {
            self.repositories.insert(to.clone(), entry);
        }
        for key in &mut self.ignored {
            if let [census::Segment::Key(table), member, ..] = key.path.as_mut_slice() {
                if table == "repositories"
                    && *member == census::Segment::Key(from.as_str().to_owned())
                {
                    *member = census::Segment::Key(to.as_str().to_owned());
                    if let KeyPlace::Member(name) = &mut key.place {
                        *name = to.as_str().to_owned();
                    }
                }
            }
        }
        for pattern in &mut self.ignore_if_unknown {
            *pattern = pattern.with_member_renamed(from.as_str(), to.as_str());
        }
        self.renamed.push((from.clone(), to));
        true
    }

    /// Remove the entry at `path`, returning it when one was present.
    pub fn remove_repo(&mut self, path: &RepoPath) -> Option<RepoEntry> {
        self.repositories.remove(path)
    }

    /// Drop every entry for which `keep` returns `false`.
    pub fn retain_repos(&mut self, keep: impl FnMut(&RepoPath, &mut RepoEntry) -> bool) {
        self.repositories.retain(keep);
    }

    /// The path a pre-TOML manifest would sit at, when one is there.
    ///
    /// `path` is the manifest path rwv looked for, so the legacy file is its
    /// sibling.
    pub fn legacy_beside(path: &Path) -> Option<PathBuf> {
        let legacy = path.with_file_name(Self::LEGACY_FILE_NAME);
        legacy.is_file().then_some(legacy)
    }

    /// The refusal for a project directory still holding a pre-TOML manifest.
    ///
    /// Report-only, and no `--fix` arm answers it: the file is hand-authored,
    /// so its comments and key order carry intent that no mechanical
    /// cross-format rewrite can place. The way out is the verbs that make a
    /// project of the repository and declare each member it lists.
    pub fn legacy_format_refusal(legacy_path: &Path) -> String {
        let project = legacy_path
            .parent()
            .and_then(|dir| {
                let projects = dir.ancestors().find(|a| {
                    a.file_name()
                        .is_some_and(|n| n == crate::workspace::PROJECTS_DIR)
                })?;
                Some(crate::workspace::slash_separated(
                    dir.strip_prefix(projects).ok()?.components(),
                ))
            })
            .unwrap_or_else(|| "<project>".to_owned());
        format!(
            "{legacy} is a YAML manifest; rwv reads {name} and converts no other format. \
             Make the repository the project with `rwv init {project} --history \
             <linear|merge|ff-only> --adopt-project-repo`, then declare each member {legacy} \
             lists with `rwv member add --adopt <path> --role <role>`; {legacy} is then read \
             by nothing.",
            legacy = legacy_path.display(),
            name = Self::FILE_NAME
        )
    }

    /// Load from a TOML file.
    ///
    /// A project directory holding only the pre-TOML manifest is refused by
    /// name; without that arm it would read as having no manifest at all.
    pub fn from_path(path: &Path) -> anyhow::Result<Self> {
        let content = match std::fs::read_to_string(path) {
            Ok(content) => content,
            Err(err) => {
                if let Some(legacy) = Self::legacy_beside(path) {
                    crate::refuse!(
                        crate::refusal::RefusalKind::LegacyManifestFormat,
                        "{}",
                        Self::legacy_format_refusal(&legacy)
                    );
                }
                return Err(anyhow::Error::new(err))
                    .with_context(|| format!("failed to read {}", path.display()));
            }
        };
        Self::from_toml_str(&content).map_err(|e| match e.downcast::<PreSchemaManifest>() {
            Ok(pre_schema) => anyhow::Error::new(PreSchemaManifest {
                path: Some(path.to_path_buf()),
                ..pre_schema
            }),
            Err(e) => match e.downcast::<UnknownManifestKeys>() {
                Ok(unknown) => anyhow::Error::new(UnknownManifestKeys {
                    path: Some(path.to_path_buf()),
                    ..unknown
                }),
                Err(e) => e.context(format!(
                    "failed to parse {} at {}",
                    Self::FILE_NAME,
                    path.display()
                )),
            },
        })
    }

    /// The remedy for any `rwv.toml` parse failure.
    ///
    /// Mirrors [`LockFile::unparseable_hint`] and differs from it in the one
    /// way that matters to an operator: the lock is generated, so its remedy
    /// is to regenerate it, and this file is not, so its remedy is an edit.
    /// Neither has a `--fix` arm, and a reader who is told only that the file
    /// failed to parse cannot tell which of the two they are looking at.
    pub fn unparseable_hint() -> String {
        format!(
            "{} is yours to edit; rwv will not rewrite a file it could not parse",
            Self::FILE_NAME
        )
    }

    /// Parse a manifest from a TOML string.
    ///
    /// A rejected `role` value carries [`Role::legacy_spelling_hint`] through
    /// [`RoleParseError`], located at the offending line by the TOML parser.
    /// A file that would load but for keys no table takes fails as
    /// [`UnknownManifestKeys`], each key named where it stands with the
    /// nearest accepted spelling.
    /// Any failure carries [`Self::unparseable_hint`] as its context, with the
    /// parser's own error kept as the source — the remedy is the same however
    /// the file broke, but only the parser can say where. A file naming
    /// member-entry keys an earlier release wrote fails as
    /// [`PreSchemaManifest`] instead, whose remedy is `rwv doctor --fix`.
    pub fn from_toml_str(content: &str) -> anyhow::Result<Self> {
        let read = Self::deserialize(toml::Deserializer::new(content));
        let document = content.parse::<toml::Table>().ok();
        let unknown = match (&read, &document) {
            (Ok(_), Some(document)) => unknown_keys(content, document),
            _ => Vec::new(),
        };
        let listed_known = match (&read, &document) {
            (Ok(manifest), Some(document)) => {
                let paths: Vec<census::KeyPath> =
                    unknown.iter().map(|key| key.path.clone()).collect();
                ignore_list::naming_known(
                    &manifest.ignore_if_unknown,
                    document,
                    &paths,
                    ignore_list::IGNORABLE,
                )
                .into_iter()
                .map(|(entry, path)| (entry, census::spelled(&path)))
                .collect()
            }
            _ => Vec::new(),
        };
        let (listed, unknown): (Vec<UnknownKey>, Vec<UnknownKey>) = match &read {
            Ok(manifest) => unknown.into_iter().partition(|key| {
                manifest
                    .ignore_if_unknown
                    .iter()
                    .any(|pattern| pattern.matches(&key.path))
            }),
            Err(_) => (Vec::new(), unknown),
        };
        let cause = match read {
            Ok(mut manifest)
                if unknown.is_empty() && (listed.is_empty() || !holds_retired_keys(content)) =>
            {
                manifest.ignored = listed;
                manifest.listed_known = listed_known;
                return Ok(manifest);
            }
            Ok(_) => None,
            Err(e) => Some(e),
        };
        let keys = pre_schema_keys(content);
        if !keys.is_empty() {
            return Err(anyhow::Error::new(PreSchemaManifest {
                keys,
                path: None,
                cause,
            }));
        }
        let retired = retired_keys(content);
        if !retired.is_empty() {
            return Err(crate::untokened!(
                Owed,
                "{} holds what an earlier release read: {}; `rwv doctor --fix` removes it, \
                 committing only that",
                Self::FILE_NAME,
                retired.join("; ")
            ));
        }
        let Some(e) = cause else {
            return Err(anyhow::Error::new(UnknownManifestKeys {
                keys: unknown,
                path: None,
            }));
        };
        let annotated = if format!("{e:#}").contains("missing field `repositories`") {
            anyhow::Error::new(e).context(format!(
                "{} holds no `repositories` table, which every manifest declares: where \
                 every member was removed, add the line `[repositories]`, as `rwv init` \
                 writes it for a project with no members; an emptied or truncated file is no \
                 manifest: put back the content of a commit whose rwv.toml parses",
                Self::FILE_NAME
            ))
        } else {
            anyhow::Error::new(e)
        };
        match unknown_value_remedy(Self::FILE_NAME, &format!("{annotated:#}")) {
            Some(remedy) => Err(annotated.context(remedy)),
            None => Err(annotated.context(Self::unparseable_hint())),
        }
    }

    /// Parse `rwv.toml` as read at a commit other than the checked-out tip.
    ///
    /// A file naming keys an earlier release wrote declares nothing: no
    /// member, no integration, no setting. Nothing of it is interpreted.
    pub fn from_other_commit(content: &str) -> anyhow::Result<Self> {
        match Self::from_toml_str(content) {
            Err(e) if e.is::<PreSchemaManifest>() => Ok(Self::declaring_nothing()),
            read => read,
        }
    }

    fn declaring_nothing() -> Self {
        Self {
            history: None,
            repositories: BTreeMap::new(),
            integrations: BTreeMap::new(),
            workweave: None,
            renamed: Vec::new(),
            ignore_if_unknown: Vec::new(),
            ignored: Vec::new(),
            listed_known: Vec::new(),
        }
    }

    /// Makes `change` to the manifest `path` holds and writes it back as an
    /// edit of only the entries and keys `change` set, added or removed;
    /// returns the manifest the file now declares. The only way rwv writes
    /// the file.
    pub fn edit_file(path: &Path, change: impl FnOnce(&mut Manifest)) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let (edited, after) = Self::edit_text(&text, change).with_context(|| {
            format!("failed to parse {} at {}", Self::FILE_NAME, path.display())
        })?;
        if edited != text {
            crate::durable_file::replace(path, edited.as_bytes())
                .with_context(|| format!("failed to write {}", path.display()))?;
        }
        Ok(after)
    }

    /// `text` with `change` made to the manifest it declares, as
    /// [`Self::edit_file`] would write it, and that manifest.
    ///
    /// A new table goes at its serializer place among its siblings when they
    /// stand in serializer order, else after the last of them; a new key in
    /// an existing table likewise. A changed value keeps its key and its
    /// trailing comment.
    ///
    /// A text the change edits also gets its `ignore-if-unknown` converged:
    /// it names each key present that this release does not know, and each
    /// it knows that is safe for an older one to ignore.
    pub fn edit_text(
        text: &str,
        change: impl FnOnce(&mut Manifest),
    ) -> anyhow::Result<(String, Self)> {
        Self::edit_text_listing(text, change, ignore_list::IGNORABLE)
    }

    fn edit_text_listing(
        text: &str,
        change: impl FnOnce(&mut Manifest),
        ignorable: &[&str],
    ) -> anyhow::Result<(String, Self)> {
        let before = Self::from_toml_str(text)?;
        let mut after = before.clone();
        change(&mut after);
        let edited = edit::edit(text, &before, &after)?;
        if edited == text {
            return Ok((edited, after));
        }
        let edited = match edited.parse::<toml::Table>() {
            Ok(document) => {
                let unknown: Vec<census::KeyPath> = unknown_keys(&edited, &document)
                    .into_iter()
                    .map(|key| key.path)
                    .collect();
                ignore_list::converge(&edited, &document, &unknown, ignorable)
            }
            Err(_) => edited,
        };
        let read = Self::from_toml_str(&edited).map_err(|e| {
            crate::untokened!(
                InternalInvariant,
                "the edited manifest does not load: {e:#}"
            )
        })?;
        after.ignore_if_unknown = read.ignore_if_unknown;
        after.ignored = read.ignored;
        after.listed_known = read.listed_known;
        Ok((edited, after))
    }

    /// What the manifest declares, as a TOML value.
    pub(crate) fn declared(&self) -> anyhow::Result<toml::Table> {
        edit::declared(self)
    }

    /// Whether `self` and `other` declare the same members, settings and
    /// integrations, and list and hold the same keys this release does not
    /// know.
    pub fn declares_same(&self, other: &Manifest) -> bool {
        matches!((self.whole(), other.whole()), (Ok(a), Ok(b)) if a == b)
    }

    /// What the file says: [`Self::declared`], the `ignore-if-unknown` list,
    /// and each key it names that this release read as absent, at its path. A
    /// listed key under a member or integration the manifest no longer has
    /// goes with it.
    pub(crate) fn whole(&self) -> anyhow::Result<toml::Table> {
        let mut table = self.declared()?;
        if !self.ignore_if_unknown.is_empty() {
            table.insert(
                ignore_list::KEY.to_owned(),
                toml::Value::Array(
                    self.ignore_if_unknown
                        .iter()
                        .map(|pattern| toml::Value::String(pattern.spelled().to_owned()))
                        .collect(),
                ),
            );
        }
        for key in self
            .ignored
            .iter()
            .filter(|key| self.holds_entry_of(&key.path))
        {
            put_at(&mut table, &key.path, key.value.clone());
        }
        Ok(table)
    }

    fn holds_entry_of(&self, path: &[census::Segment]) -> bool {
        use census::Segment;
        match path {
            [Segment::Key(table), Segment::Key(member), _, ..] if table == "repositories" => {
                self.repositories.keys().any(|key| key.as_str() == member)
            }
            [Segment::Key(table), Segment::Key(name), _, ..] if table == "integrations" => {
                self.integrations.contains_key(name)
            }
            _ => true,
        }
    }

    /// The members of `other`, with the keys `ignore-if-unknown` names in
    /// their entries, in place of this manifest's.
    pub(crate) fn keep_repositories_of(&mut self, other: &Manifest) {
        let in_members = |key: &&UnknownKey| matches!(key.path.first(), Some(census::Segment::Key(t)) if t == "repositories");
        self.repositories = other.repositories.clone();
        self.ignored.retain(|key| !in_members(&key));
        self.ignored
            .extend(other.ignored.iter().filter(in_members).cloned());
    }

    /// Each `ignore-if-unknown` entry naming a key this release knows, with
    /// that key's path: older releases that read the list ignore the key, and
    /// the next write removes the entry.
    pub fn listed_known(&self) -> &[(String, String)] {
        &self.listed_known
    }

    /// The keys `ignore-if-unknown` names that this release read as absent.
    pub fn ignored(&self) -> &[UnknownKey] {
        &self.ignored
    }
}

// ---------------------------------------------------------------------------
// Lock file — pinned SHAs
// ---------------------------------------------------------------------------

/// A single entry in an `rwv.lock` file as parsed from JSON — version is
/// the raw string scalar; it has not yet been verified against any repo.
///
/// Use [`LockFile::resolve_versions`] to upgrade to [`ResolvedLockEntry`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockEntry {
    #[serde(rename = "type")]
    pub vcs_type: VcsType,
    pub url: RepoUrl,
    pub version: RawRevisionId,
}

/// A parsed `rwv.lock` file — entries carry raw, unresolved version
/// strings (tag/branch/SHA — unknown which). This is the parse-boundary
/// type: only [`LockFile::from_path`] / deserialization produces one.
/// To compare against a real commit SHA, run
/// [`LockFile::resolve_versions`] first.
///
/// ## Accessor contract
///
/// Callers outside this module should use the accessor methods to traverse
/// the repository set rather than touching `repositories` directly:
///
/// - [`LockFile::iter_repo_paths`] — iterate over every [`RepoPath`] key.
/// - [`LockFile::get_entry`] — look up a single [`LockEntry`] by path.
/// - [`LockFile::iter_entries`] — iterate over `(path, entry)` pairs.
/// - [`LockFile::len`] — number of repositories.
/// - [`LockFile::is_empty`] — true when there are no repositories.
/// - [`LockFile::contains_repo`] — test whether a path is present.
/// - [`LockFile::insert_entry`] — add or replace one entry.
///
/// The `repositories` field is `pub(crate)`; external callers must use the
/// accessor methods above.
///
/// `deny_unknown_fields` here and on [`LockEntry`]: every field is derived
/// from the members, so a binary that does not know one can neither keep it
/// current nor drop it without loss, and refuses the lock instead.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockFile {
    pub(crate) repositories: BTreeMap<RepoPath, LockEntry>,
}

/// A single lock entry whose `version` has been resolved against a real
/// repo on disk and now carries the canonical commit SHA.
#[derive(Debug, Clone, Serialize)]
pub struct ResolvedLockEntry {
    #[serde(rename = "type")]
    pub vcs_type: VcsType,
    pub url: RepoUrl,
    pub version: ResolvedRevisionId,
}

/// A lock file whose entries are all resolved [`ResolvedLockEntry`]s.
///
/// There is no [`serde::Deserialize`] impl on purpose — the only way to
/// obtain a `ResolvedLockFile` is via [`LockFile::resolve_versions`] (or
/// via [`crate::lock::generate_lock`], which constructs entries from
/// [`crate::views::Views::head`] return values that are already
/// canonical-SHA-form). This makes the parse/resolve boundary visible in
/// the type system.
///
/// ## Accessor contract
///
/// Callers outside this module should use the accessor methods to traverse
/// the repository set rather than touching `repositories` directly:
///
/// - [`ResolvedLockFile::iter_repo_paths`] — iterate over every [`RepoPath`] key.
/// - [`ResolvedLockFile::get_entry`] — look up a single [`ResolvedLockEntry`] by path.
/// - [`ResolvedLockFile::iter_entries`] — iterate over `(path, entry)` pairs.
/// - [`ResolvedLockFile::len`] — number of repositories.
/// - [`ResolvedLockFile::is_empty`] — true when there are no repositories.
/// - [`ResolvedLockFile::contains_repo`] — test whether a path is present.
///
/// The `repositories` field is `pub(crate)`; external callers must use the
/// accessor methods above.
#[derive(Debug, Clone, Serialize)]
pub struct ResolvedLockFile {
    pub(crate) repositories: BTreeMap<RepoPath, ResolvedLockEntry>,
}

impl ResolvedLockEntry {
    /// This entry in the raw form `rwv.lock` stores.
    ///
    /// The missing `Deserialize` above makes raw-to-resolved unreachable
    /// without resolving. The reverse is sound — a resolved SHA is already a
    /// well-formed raw version string — and lives here so that appending a
    /// freshly generated entry to an existing lock does not mean
    /// reconstructing a [`LockEntry`] field by field at the call site.
    pub fn to_raw(&self) -> LockEntry {
        LockEntry {
            vcs_type: self.vcs_type,
            url: self.url.clone(),
            version: crate::vcs::RawRevisionId::new(self.version.id().as_str()),
        }
    }
}

impl LockFile {
    /// The lock file's name inside a project directory.
    ///
    /// Public for the same reason [`Manifest::FILE_NAME`] is: operators name
    /// it in `.gitattributes` merge rules and in `git` invocations, so it is
    /// an interface. The constant keeps it spelled once.
    pub const FILE_NAME: &'static str = "rwv.lock";

    /// Insert `entry` at `path`, returning whatever it displaced.
    pub fn insert_entry(&mut self, path: RepoPath, entry: LockEntry) -> Option<LockEntry> {
        self.repositories.insert(path, entry)
    }

    /// Iterate over every [`RepoPath`] in the lock file, in sorted order.
    ///
    /// This is the preferred accessor for callers that only need keys;
    /// use [`iter_entries`][Self::iter_entries] when you also need the
    /// corresponding [`LockEntry`].
    pub fn iter_repo_paths(&self) -> impl Iterator<Item = &RepoPath> {
        self.repositories.keys()
    }

    /// Look up a single [`LockEntry`] by its [`RepoPath`].
    ///
    /// Returns `None` when the path is not present in the lock file.
    pub fn get_entry(&self, path: &RepoPath) -> Option<&LockEntry> {
        self.repositories.get(path)
    }

    /// Iterate over `(path, entry)` pairs in the lock file, in sorted order.
    ///
    /// Use this when you need both the key and the value; prefer
    /// [`iter_repo_paths`][Self::iter_repo_paths] when only the path is
    /// needed, and [`get_entry`][Self::get_entry] for random access.
    pub fn iter_entries(&self) -> impl Iterator<Item = (&RepoPath, &LockEntry)> {
        self.repositories.iter()
    }

    /// Return the number of repositories in the lock file.
    pub fn len(&self) -> usize {
        self.repositories.len()
    }

    /// Return `true` if the lock file contains no repositories.
    pub fn is_empty(&self) -> bool {
        self.repositories.is_empty()
    }

    /// Return `true` if the lock file contains an entry for `path`.
    pub fn contains_repo(&self, path: &RepoPath) -> bool {
        self.repositories.contains_key(path)
    }

    /// Entries whose version is a name rather than a commit id. Such an
    /// entry is not a pin: it resolves to wherever the name points when the
    /// lock is read, and to nothing once the name is gone.
    pub fn entries_pinned_by_name(&self) -> impl Iterator<Item = (&RepoPath, &RawRevisionId)> {
        self.repositories
            .iter()
            .filter(|(_, entry)| !entry.version.is_commit_id())
            .map(|(path, entry)| (path, &entry.version))
    }

    /// Return a reference to the underlying `BTreeMap` of repositories.
    ///
    /// Use this only when a `&BTreeMap<RepoPath, LockEntry>` is structurally
    /// required (e.g., index access `map[&key]`). Prefer
    /// [`iter_entries`][Self::iter_entries] or [`get_entry`][Self::get_entry]
    /// for all other access patterns.
    pub fn repo_map(&self) -> &BTreeMap<RepoPath, LockEntry> {
        &self.repositories
    }

    pub fn from_path(path: &Path) -> anyhow::Result<Self> {
        Self::read_from(std::fs::read_to_string(path), path.display())
    }

    /// Load the lock file at a project's [`StatePath`].
    pub fn from_state(path: &StatePath) -> anyhow::Result<Self> {
        Self::read_from(path.read_to_string(), path)
    }

    /// Where the lock file of the project in `project_dir` lives.
    pub fn path_in(project_dir: &Path) -> StatePath {
        StateFile::ProjectLock.in_dir(project_dir)
    }

    fn read_from(
        read: std::io::Result<String>,
        shown: impl std::fmt::Display,
    ) -> anyhow::Result<Self> {
        let content = read.with_context(|| format!("failed to read {shown}"))?;
        Self::from_json_str(&content)
            .with_context(|| format!("failed to parse rwv.lock at {shown}"))
    }

    /// The remedy for any `rwv.lock` parse failure.
    ///
    /// The lock is fully derived state — see [`crate::lock::generate_lock`] —
    /// so an old YAML-era lock, truncation, and hand damage all have the same
    /// fix: regenerate it, rather than diagnose the specific cause.
    pub fn unparseable_hint() -> String {
        "rwv.lock could not be parsed; restore it from version control, or run `rwv lock` to write \
         it afresh — a lock that does not parse pins nothing, so each member then needs its pin \
         back from `rwv member pin` or `rwv update --remote`"
            .to_string()
    }

    /// Parse a lock file from a JSON string.
    ///
    /// Used by snapshot reads, where content is obtained via
    /// [`crate::vcs::History::file`] rather than from the
    /// working tree. A parse failure carries [`Self::unparseable_hint`] as its
    /// context, with the serde error kept as the source: the remedy is the
    /// same for every cause, but a lock rwv itself just wrote failing to parse
    /// means regenerating it will not help, and then the cause is the only
    /// thing that tells you so.
    pub fn from_json_str(content: &str) -> anyhow::Result<Self> {
        serde_json::from_str(content).map_err(|e| {
            let unknown = Self::unknown_fields(content);
            let newer = match unknown.as_slice() {
                [] => unknown_value_remedy("rwv.lock", &format!("{e:#}")),
                _ => Some(format!(
                    "rwv.lock holds {}, which this rwv does not read: {}",
                    unknown.join(", "),
                    written_by_a_newer_rwv()
                )),
            };
            match newer {
                Some(remedy) => anyhow::Error::new(e).context(NewerRwvLock(remedy)),
                None => anyhow::Error::new(e).context(Self::unparseable_hint()),
            }
        })
    }

    /// The fields of `content` no lock this binary writes holds, each spelled
    /// where it stands; empty when `content` is not a JSON object.
    fn unknown_fields(content: &str) -> Vec<String> {
        let Ok(serde_json::Value::Object(top)) = serde_json::from_str(content) else {
            return Vec::new();
        };
        let lock_fields = crate::integration::settings_struct_keys::<LockFile>();
        let entry_fields = crate::integration::settings_struct_keys::<LockEntry>();
        let mut unknown: Vec<String> = top
            .keys()
            .filter(|key| !lock_fields.contains(&key.as_str()))
            .map(|key| format!("`{key}`"))
            .collect();
        if let Some(serde_json::Value::Object(entries)) = top.get("repositories") {
            for (member, entry) in entries {
                if let serde_json::Value::Object(fields) = entry {
                    unknown.extend(
                        fields
                            .keys()
                            .filter(|key| !entry_fields.contains(&key.as_str()))
                            .map(|key| format!("`{key}` in the entry for {member}")),
                    );
                }
            }
        }
        unknown
    }

    /// Consume the raw lock file and resolve each entry's `version`
    /// against its on-disk repo, producing a [`ResolvedLockFile`] whose
    /// entries carry canonical commit SHAs.
    ///
    /// Semantics (matches pre-split behavior):
    /// - Repos missing on disk are silently skipped; their entries are
    ///   not present in the returned [`ResolvedLockFile`]. Callers that
    ///   need an "all entries" view should iterate the raw [`LockFile`]
    ///   before resolving (or keep a clone).
    /// - Repos whose `version` cannot be resolved by the local repo
    ///   (e.g. a tag or SHA the clone has never seen) are returned in
    ///   the failure list as `(RepoPath, RawRevisionId)` so callers can
    ///   surface the unresolved string in a diagnostic.
    ///
    /// Takes `self` (not `&mut self`) because the raw → resolved
    /// transformation is one-way: once an entry is resolved, the raw
    /// string would be misleading to keep around.
    pub fn resolve_versions(
        self,
        views: &crate::views::Views,
        workspace_dir: &Path,
    ) -> (ResolvedLockFile, Vec<(RepoPath, RawRevisionId, VcsType)>) {
        let LockFile { repositories } = self;
        let mut resolved = BTreeMap::new();
        let mut failures: Vec<(RepoPath, RawRevisionId, VcsType)> = Vec::new();
        for (repo_path, entry) in repositories {
            let repo_abs = workspace_dir.join(repo_path.as_path());
            let LockEntry {
                vcs_type,
                url,
                version,
            } = entry;
            if !repo_abs.exists() {
                // Missing on disk: silently skip (pre-split behavior).
                continue;
            }
            let vcs = crate::vcs::vcs_for(vcs_type);
            let found = views.handle(&*vcs, &repo_abs).and_then(|checkout| {
                checkout.resolve_spelled(&crate::vcs::Spelled::in_lock(version.as_str()))
            });
            match found {
                Ok(Some(resolved_rev)) => {
                    resolved.insert(
                        repo_path,
                        ResolvedLockEntry {
                            vcs_type,
                            url,
                            version: resolved_rev,
                        },
                    );
                }
                Ok(None) | Err(_) => failures.push((repo_path, version, vcs_type)),
            }
        }
        (
            ResolvedLockFile {
                repositories: resolved,
            },
            failures,
        )
    }
}

impl ResolvedLockFile {
    /// Iterate over every [`RepoPath`] in the resolved lock file, in sorted
    /// order.
    ///
    /// This is the preferred accessor for callers that only need keys;
    /// use [`iter_entries`][Self::iter_entries] when you also need the
    /// corresponding [`ResolvedLockEntry`].
    pub fn iter_repo_paths(&self) -> impl Iterator<Item = &RepoPath> {
        self.repositories.keys()
    }

    /// Look up a single [`ResolvedLockEntry`] by its [`RepoPath`].
    ///
    /// Returns `None` when the path is not present in the resolved lock file.
    pub fn get_entry(&self, path: &RepoPath) -> Option<&ResolvedLockEntry> {
        self.repositories.get(path)
    }

    /// Iterate over `(path, entry)` pairs in the resolved lock file, in
    /// sorted order.
    ///
    /// Use this when you need both the key and the value; prefer
    /// [`iter_repo_paths`][Self::iter_repo_paths] when only the path is
    /// needed, and [`get_entry`][Self::get_entry] for random access.
    pub fn iter_entries(&self) -> impl Iterator<Item = (&RepoPath, &ResolvedLockEntry)> {
        self.repositories.iter()
    }

    /// Return the number of repositories in the resolved lock file.
    pub fn len(&self) -> usize {
        self.repositories.len()
    }

    /// Return `true` if the resolved lock file contains no repositories.
    pub fn is_empty(&self) -> bool {
        self.repositories.is_empty()
    }

    /// Return `true` if the resolved lock file contains an entry for `path`.
    pub fn contains_repo(&self, path: &RepoPath) -> bool {
        self.repositories.contains_key(path)
    }

    /// Return a reference to the underlying `BTreeMap` of repositories.
    ///
    /// Use this only when a `&BTreeMap<RepoPath, ResolvedLockEntry>` is
    /// structurally required (e.g., index access `map[&key]`). Prefer
    /// [`iter_entries`][Self::iter_entries] or [`get_entry`][Self::get_entry]
    /// for all other access patterns.
    pub fn repo_map(&self) -> &BTreeMap<RepoPath, ResolvedLockEntry> {
        &self.repositories
    }
}

/// The line a verb that reads every project prints, in place of refusing, for
/// one whose files do not load.
pub fn unreadable_project_warning(name: &ProjectName, error: &anyhow::Error) -> String {
    format!(
        "warning: skipping project {name}: manifest unreadable ({error:#}); \
         run `rwv doctor` for details"
    )
}

// ---------------------------------------------------------------------------
// Project — a resolved project on disk
// ---------------------------------------------------------------------------

/// A project directory with its manifest and optional lock file.
#[derive(Debug)]
pub struct Project {
    /// Path to the project directory (e.g., `projects/web-app/`).
    pub dir: PathBuf,
    pub name: ProjectName,
    pub manifest: Manifest,
    pub lock: Option<LockFile>,
}

impl Project {
    /// Load the project named `name` from `dir`.
    ///
    /// The name is the caller's to supply, not this loader's to re-derive: a
    /// caller reaches a project directory by rendering a name it already
    /// holds, so deriving one back out of the path is a second source for a
    /// value that has an owner, and the two can disagree.
    pub fn from_dir(dir: &Path, name: ProjectName) -> anyhow::Result<Self> {
        // Neither loader is wrapped here. Each already names its own file and
        // path, and a caller that reports this error has no other way to tell
        // which of the two files failed.
        let manifest = Manifest::from_path(&dir.join(Manifest::FILE_NAME))?;
        let lock_path = LockFile::path_in(dir);
        let lock = if lock_path.exists() {
            Some(LockFile::from_state(&lock_path)?)
        } else {
            None
        };

        Ok(Self {
            dir: dir.to_path_buf(),
            name,
            manifest,
            lock,
        })
    }

    /// Load a project from its directory without parsing `rwv.lock`.
    ///
    /// This is the recovery-path loader used by `rwv abort`. When a sync
    /// leaves the project repo in a mid-rebase state, `rwv.lock` may contain
    /// git conflict markers and fail to parse. Abort only needs
    /// the project identity and manifest (to find repo paths); it never reads
    /// the lock. Using this variant makes that contract explicit so reviewers
    /// can see "this caller intentionally skips the lock".
    ///
    /// The returned `Project` always has `lock: None`, regardless of whether
    /// `rwv.lock` exists or what it contains.
    pub fn from_dir_skip_lock(dir: &Path, name: ProjectName) -> anyhow::Result<Self> {
        let manifest = Manifest::from_path(&dir.join(Manifest::FILE_NAME))?;

        Ok(Self {
            dir: dir.to_path_buf(),
            name,
            manifest,
            lock: None,
        })
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    #[allow(unused_imports)]
    use crate::vcs::ResolvedRevisionId;

    // ========================================================================
    // RepoKey
    // ========================================================================

    fn member(path: &str) -> RepoKey {
        RepoKey::Member(RepoPath::new(path).unwrap())
    }

    #[test]
    fn a_repo_key_is_the_text_op_state_and_json_have_always_held() {
        assert_eq!(RepoKey::Project.to_string(), "(project)");
        assert_eq!(member("github/o/r").to_string(), "github/o/r");
        assert_eq!(
            serde_json::to_string(&RepoKey::Project).unwrap(),
            "\"(project)\""
        );
        assert_eq!(
            serde_json::to_string(&member("github/o/r")).unwrap(),
            "\"github/o/r\""
        );
    }

    #[test]
    fn a_map_keyed_by_repo_keys_serializes_in_the_order_of_the_text() {
        let mut tips = BTreeMap::new();
        tips.insert(member("github/zeta/z"), 3);
        tips.insert(RepoKey::Project, 1);
        tips.insert(member("github/alpha/a"), 2);
        tips.insert(member("!odd/path"), 0);

        let by_text: BTreeMap<String, i32> =
            tips.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        assert_eq!(
            serde_json::to_string(&tips).unwrap(),
            serde_json::to_string(&by_text).unwrap(),
            "the ordering of the keys is the ordering of their text, so the records keep their bytes"
        );
    }

    #[test]
    fn a_record_key_is_read_as_written_and_nothing_looser() {
        assert_eq!(
            serde_json::from_str::<RepoKey>("\"(project)\"").unwrap(),
            RepoKey::Project
        );
        assert_eq!(
            serde_json::from_str::<RepoKey>("\"github/o/r\"").unwrap(),
            member("github/o/r")
        );
        assert_eq!(
            serde_json::from_str::<RepoKey>("\"./github/o/r\"").unwrap(),
            member("./github/o/r"),
            "reading a record does not normalize its key the way an operator's spelling is"
        );
        assert!(serde_json::from_str::<RepoKey>("\"github\\\\o\\\\r\"").is_err());
    }

    #[test]
    fn the_project_spelling_is_no_member_path() {
        assert_eq!(
            RepoPath::new("(project)").unwrap_err(),
            RepoPathError::ProjectRepo
        );
    }

    #[test]
    fn an_operator_spelling_of_a_repo_is_normalized() {
        for spelling in [
            "github/o/r",
            "./github/o/r/",
            ".\\github\\o\\r\\",
            "github\\o\\r",
            "  ./github/o/r  ",
        ] {
            assert_eq!(
                spelling.parse::<RepoOperand>().unwrap(),
                RepoOperand::Member(RepoPath::new("github/o/r").unwrap()),
                "{spelling:?}"
            );
        }
    }

    #[test]
    fn the_project_repo_is_named_by_its_directory() {
        let web = ProjectName::new("web").unwrap();
        for spelling in ["projects/web", "./projects/web/", " projects\\web "] {
            assert_eq!(
                spelling.parse::<RepoOperand>().unwrap(),
                RepoOperand::Project(web.clone()),
                "{spelling:?}"
            );
        }
        assert_eq!(
            "projects/org/app".parse::<RepoOperand>().unwrap(),
            RepoOperand::Project(ProjectName::new("org/app").unwrap()),
            "a project name may nest"
        );
        assert_eq!(RepoOperand::Project(web).to_string(), "projects/web");
    }

    #[test]
    fn an_operand_names_the_project_it_means() {
        let web = ProjectName::new("web").unwrap();
        let other = ProjectName::new("other").unwrap();
        assert_eq!(
            RepoOperand::of(&RepoKey::Project, &web),
            RepoOperand::Project(web.clone())
        );
        assert_ne!(
            RepoOperand::of(&RepoKey::Project, &web),
            RepoOperand::of(&RepoKey::Project, &other),
            "another project's repo is not this one's"
        );
        assert_eq!(
            RepoOperand::of(&member("github/o/r"), &web),
            RepoOperand::of(&member("github/o/r"), &other),
            "a member is the same repo in every project"
        );
    }

    #[test]
    fn a_reset_operand_names_one_branch_of_a_member_only_after_a_colon() {
        let bare: ResetOperand = "github/o/r".parse().unwrap();
        assert_eq!(bare.branch, None);
        let named: ResetOperand = "github/o/r:main".parse().unwrap();
        assert_eq!(
            named.repo,
            RepoOperand::of(&member("github/o/r"), &ProjectName::new("p").unwrap())
        );
        assert_eq!(named.branch.as_deref(), Some("main"));
        assert_eq!(named.to_string(), "github/o/r:main");
        for refused in [
            "github/o/r:",
            "projects/web:main",
            ":main",
            "github/o/r:a b",
        ] {
            assert!(refused.parse::<ResetOperand>().is_err(), "{refused}");
        }
    }

    #[test]
    fn the_record_spelling_of_the_project_repo_is_no_operand() {
        assert!("(project)".parse::<RepoOperand>().is_err());
    }

    #[test]
    fn an_operator_spelling_that_names_nothing_is_refused() {
        for spelling in ["", "  ", "./", "/", ".\\", "\\", "projects"] {
            let parsed = spelling.parse::<RepoOperand>();
            if spelling == "projects" {
                assert_eq!(
                    parsed.unwrap(),
                    RepoOperand::Member(RepoPath::new("projects").unwrap()),
                    "a member directory may be called projects"
                );
            } else {
                assert!(parsed.is_err(), "{spelling:?}");
            }
        }
    }

    // ========================================================================
    // IntegrationConfig — new transparent mapping API
    // ========================================================================

    /// Deserialize a bare scalar through the manifest's codec.
    ///
    /// TOML has no bare-scalar document, so a newtype whose validation lives
    /// in its `Deserialize` is reached through a [`toml::Value`] rather than
    /// by parsing a one-line file.
    fn from_scalar<T: serde::de::DeserializeOwned>(s: &str) -> Result<T, toml::de::Error> {
        toml::Value::String(s.to_owned()).try_into()
    }

    /// The inverse of [`from_scalar`], for round-trip assertions.
    fn to_scalar<T: Serialize>(value: &T) -> String {
        match toml::Value::try_from(value).unwrap() {
            toml::Value::String(s) => s,
            other => panic!("expected a string scalar, got {other:?}"),
        }
    }

    #[derive(serde::Deserialize, Default, Debug, PartialEq)]
    struct TestSettings {
        #[serde(default)]
        files: Vec<String>,
        #[serde(default)]
        count: u32,
    }

    #[test]
    fn integration_config_default_is_empty_table() {
        let config = IntegrationConfig::default();
        assert_eq!(config.enablement(), Enablement::Default);
    }

    #[test]
    fn integration_config_enabled_true_is_on() {
        let config = IntegrationConfig::from_toml("enabled = true");
        assert_eq!(config.enablement(), Enablement::On);
    }

    #[test]
    fn integration_config_enabled_false_is_off() {
        let config = IntegrationConfig::from_toml("enabled = false");
        assert_eq!(config.enablement(), Enablement::Off);
    }

    #[test]
    fn integration_config_enabled_absent_is_default() {
        let config = IntegrationConfig::from_toml("files = [\"foo.txt\"]");
        assert_eq!(config.enablement(), Enablement::Default);
    }

    #[test]
    fn a_table_read_outside_a_manifest_refuses_an_enabled_that_is_not_a_boolean() {
        let err = toml::from_str::<IntegrationConfig>("enabled = \"false\"").unwrap_err();
        assert!(
            err.to_string().contains("expected `true` or `false`"),
            "got: {err}"
        );
    }

    #[test]
    fn enablement_resolves_against_the_integrations_default() {
        use crate::integrations::{CargoWorkspace, Gita};

        let on_by_default = CargoWorkspace;
        let off_by_default = Gita;
        assert!(on_by_default.default_enabled() && !off_by_default.default_enabled());

        assert!(Enablement::Default.resolve(&on_by_default));
        assert!(!Enablement::Default.resolve(&off_by_default));
        assert!(Enablement::On.resolve(&on_by_default));
        assert!(Enablement::On.resolve(&off_by_default));
        assert!(!Enablement::Off.resolve(&on_by_default));
        assert!(!Enablement::Off.resolve(&off_by_default));
    }

    #[test]
    fn integration_config_settings_deserializes_files_list() {
        let config = IntegrationConfig::from_toml("enabled = true\nfiles = [\"a.txt\", \"b.txt\"]");
        let settings: TestSettings = config.settings().unwrap();
        assert_eq!(settings.files, vec!["a.txt", "b.txt"]);
    }

    #[test]
    fn integration_config_settings_returns_default_when_keys_missing() {
        let config = IntegrationConfig::from_toml("enabled = true");
        let settings: TestSettings = config.settings().unwrap();
        assert_eq!(settings, TestSettings::default());
    }

    #[test]
    fn integration_config_settings_errors_on_wrong_type() {
        // `files` expects a sequence, but we supply a scalar — parse error surfaces.
        let config = IntegrationConfig::from_toml("files = \"not-a-list\"");
        assert!(config.settings::<TestSettings>().is_err());
    }

    #[test]
    fn integration_config_arbitrary_keys_round_trip() {
        // IntegrationConfig should preserve unknown keys through serde.
        let text = "enabled = true\nfiles = [\"x.json\"]\ncount = 42\n";
        let config: IntegrationConfig = toml::from_str(text).unwrap();
        let restored = toml::to_string(&config).unwrap();
        let config2: IntegrationConfig = toml::from_str(&restored).unwrap();
        assert_eq!(config2.enablement(), Enablement::On);
        let settings: TestSettings = config2.settings().unwrap();
        assert_eq!(settings.files, vec!["x.json"]);
        assert_eq!(settings.count, 42);
    }

    #[test]
    fn integration_config_default_serializes_as_empty_table() {
        let config = IntegrationConfig::default();
        let text = toml::to_string(&config).unwrap();
        // Deserializing back should still give us an empty table
        let restored: IntegrationConfig = toml::from_str(&text).unwrap();
        assert_eq!(restored.enablement(), Enablement::Default);
    }

    // -- Manifest test fixtures ----------------------------------------------

    const VALID_MANIFEST: &str = r#"
[repositories."github/acme/server"]
type = "git"
url = "https://github.com/acme/server.git"
branch = "main"
role = "owned"

[repositories."github/acme/client"]
type = "git"
url = "https://github.com/acme/client.git"
branch = "develop"
role = "fork"

[integrations.cargo-workspace]
enabled = true
"#;

    const MINIMAL_MANIFEST: &str = r#"
[repositories."github/acme/server"]
type = "git"
url = "https://github.com/acme/server.git"
branch = "main"
role = "owned"
"#;

    const VALID_LOCK: &str = r#"{
  "repositories": {
    "github/acme/server": {
      "type": "git",
      "url": "https://github.com/acme/server.git",
      "version": "abc123def456"
    }
  }
}
"#;

    // ========================================================================
    // Role::is_active
    // ========================================================================

    #[test]
    fn role_owned_is_active() {
        assert!(Role::Owned.is_active());
    }

    #[test]
    fn role_fork_is_active() {
        assert!(Role::Fork.is_active());
    }

    #[test]
    fn role_dependency_is_active() {
        assert!(Role::Dependency.is_active());
    }

    #[test]
    fn role_reference_is_not_active() {
        assert!(!Role::Reference.is_active());
    }

    // ========================================================================
    // Manifest::from_path — valid files
    // ========================================================================

    #[test]
    fn manifest_from_path_valid() {
        let dir = crate::tempdir().unwrap();
        let path = dir.path().join(Manifest::FILE_NAME);
        std::fs::write(&path, VALID_MANIFEST).unwrap();

        let m = Manifest::from_path(&path).unwrap();
        assert_eq!(m.repositories.len(), 2);
        assert_eq!(m.integrations.len(), 1);
    }

    #[test]
    fn manifest_from_path_minimal() {
        let dir = crate::tempdir().unwrap();
        let path = dir.path().join(Manifest::FILE_NAME);
        std::fs::write(&path, MINIMAL_MANIFEST).unwrap();

        let m = Manifest::from_path(&path).unwrap();
        assert_eq!(m.repositories.len(), 1);
        assert!(m.integrations.is_empty());
    }

    // ========================================================================
    // Manifest::from_path — error cases
    // ========================================================================

    #[test]
    fn manifest_from_path_missing_file() {
        let dir = crate::tempdir().unwrap();
        let result = Manifest::from_path(&dir.path().join("nonexistent.yaml"));
        assert!(result.is_err());
        let msg = format!("{}", result.unwrap_err());
        assert!(
            msg.contains("failed to read") || msg.contains("nonexistent.yaml"),
            "expected read error, got: {msg}"
        );
    }

    #[test]
    fn manifest_from_path_invalid_yaml() {
        let dir = crate::tempdir().unwrap();
        let path = dir.path().join("bad.yaml");
        std::fs::write(&path, "{{{{not yaml at all::::").unwrap();

        let result = Manifest::from_path(&path);
        assert!(result.is_err());
    }

    #[test]
    fn manifest_from_path_without_repositories_key_is_no_manifest() {
        let dir = crate::tempdir().unwrap();
        let path = dir.path().join("missing.toml");
        std::fs::write(&path, "[integrations]\n").unwrap();

        let err = format!("{:#}", Manifest::from_path(&path).unwrap_err());
        assert!(err.contains("holds no `repositories` table"), "{err}");
    }

    #[test]
    fn manifest_from_path_wrong_role_value() {
        let dir = crate::tempdir().unwrap();
        let path = dir.path().join("bad_role.toml");
        std::fs::write(
            &path,
            r#"
[repositories.foo]
type = "git"
url = "https://example.com"
branch = "main"
role = "nonexistent_role"
"#,
        )
        .unwrap();

        let result = Manifest::from_path(&path);
        assert!(result.is_err(), "unknown role should cause a parse error");
    }

    #[test]
    fn manifest_from_path_missing_url_in_entry() {
        let dir = crate::tempdir().unwrap();
        let path = dir.path().join("no_url.toml");
        std::fs::write(
            &path,
            r#"
[repositories.foo]
type = "git"
branch = "main"
role = "owned"
"#,
        )
        .unwrap();

        let result = Manifest::from_path(&path);
        assert!(result.is_err(), "missing url should cause a parse error");
    }

    // ========================================================================
    // LockFile::from_path — valid files
    // ========================================================================

    #[test]
    fn lock_from_path_valid() {
        let dir = crate::tempdir().unwrap();
        let path = dir.path().join("rwv.lock");
        std::fs::write(&path, VALID_LOCK).unwrap();

        let lock = LockFile::from_path(&path).unwrap();
        assert_eq!(lock.repositories.len(), 1);
    }

    // ========================================================================
    // LockFile::from_path — error cases
    // ========================================================================

    #[test]
    fn lock_from_path_missing_file() {
        let dir = crate::tempdir().unwrap();
        let result = LockFile::from_path(&dir.path().join("nope.lock"));
        assert!(result.is_err());
    }

    #[test]
    fn lock_from_path_invalid_json() {
        let dir = crate::tempdir().unwrap();
        let path = dir.path().join("bad.lock");
        std::fs::write(&path, "not valid json {{").unwrap();

        let result = LockFile::from_path(&path);
        assert!(result.is_err());
    }

    /// The lock is fully derived state, so every parse failure — a
    /// pre-migration YAML lock, truncation, hand damage — has the same
    /// fix. The error must name it rather than surface a raw serde error.
    #[test]
    fn lock_from_path_parse_failure_names_regeneration_remedy() {
        let dir = crate::tempdir().unwrap();
        let path = dir.path().join("rwv.lock");
        std::fs::write(
            &path,
            "repositories:\n  github/acme/server:\n    version: abc123\n",
        )
        .unwrap();

        let err = LockFile::from_path(&path).unwrap_err();
        assert!(
            format!("{err:#}").contains("rwv lock"),
            "expected the regeneration remedy in the error chain, got: {err:#}"
        );
        assert!(
            err.chain().count() > 2,
            "the parse cause must survive under the remedy: a lock rwv itself \
             just wrote failing to parse means regenerating will not help, and \
             the cause is the only thing that says so. chain: {err:#}"
        );
    }

    #[test]
    fn lock_from_path_missing_repositories() {
        let dir = crate::tempdir().unwrap();
        let path = dir.path().join("empty.lock");
        std::fs::write(&path, "{}\n").unwrap();

        let result = LockFile::from_path(&path);
        assert!(result.is_err(), "lock without repositories should fail");
    }

    /// A lock from before the `workweave` field was dropped must not parse
    /// as if the field were merely absent — `deny_unknown_fields` turns a
    /// stale key into a hard error rather than a silent drop.
    #[test]
    fn lock_from_path_rejects_legacy_workweave_key() {
        let dir = crate::tempdir().unwrap();
        let path = dir.path().join("rwv.lock");
        std::fs::write(&path, r#"{"workweave": "hotfix-42", "repositories": {}}"#).unwrap();

        let result = LockFile::from_path(&path);
        assert!(
            result.is_err(),
            "a lock carrying the retired workweave key must be rejected, not silently accepted"
        );
    }

    // ========================================================================
    // Serde round-trips
    // ========================================================================

    #[test]
    fn manifest_serde_round_trip() {
        let original: Manifest = Manifest::from_toml_str(VALID_MANIFEST).unwrap();
        let (text, _) = Manifest::edit_text("[repositories]\n", |m| *m = original.clone()).unwrap();
        let restored: Manifest = Manifest::from_toml_str(&text).unwrap();

        assert_eq!(original.repositories.len(), restored.repositories.len());
        for (key, orig) in &original.repositories {
            let rest = &restored.repositories[key];
            assert_eq!(orig.vcs_type, rest.vcs_type);
            assert_eq!(orig.url.to_string(), rest.url.to_string());
            assert_eq!(orig.branch, rest.branch);
            assert_eq!(orig.role, rest.role);
        }
    }

    #[test]
    fn lock_serde_round_trip() {
        let original: LockFile = serde_json::from_str(VALID_LOCK).unwrap();
        let json = serde_json::to_string(&original).unwrap();
        let restored: LockFile = serde_json::from_str(&json).unwrap();

        assert_eq!(original.repositories.len(), restored.repositories.len());
        for (key, orig) in &original.repositories {
            let rest = &restored.repositories[key];
            assert_eq!(orig.vcs_type, rest.vcs_type);
            assert_eq!(orig.url.to_string(), rest.url.to_string());
            assert_eq!(orig.version, rest.version);
        }
    }

    #[test]
    fn role_serde_round_trip_all_variants() {
        for role in [Role::Owned, Role::Fork, Role::Dependency, Role::Reference] {
            let restored: Role = from_scalar(&to_scalar(&role)).unwrap();
            assert_eq!(role, restored);
        }
    }

    /// The back-compat alias on the legacy spelling is gone: it must not
    /// deserialize as `Role::Owned`, or a manifest carrying it would load
    /// silently under a role its author did not write.
    #[test]
    fn role_legacy_spelling_no_longer_deserializes() {
        assert!(
            from_scalar::<Role>(Role::LEGACY_SPELLING).is_err(),
            "`{}` must not parse as Role",
            Role::LEGACY_SPELLING
        );
    }

    /// A manifest carrying the legacy spelling is refused with the sentence
    /// naming the spelling that replaced it, located at the line that holds
    /// it. Nothing rewrites the file, so the sentence is the whole remedy and
    /// an operator who cannot find the offending line has not been given one.
    ///
    /// Rendered `{err:#}` because that is what surfaces this error to a
    /// person; `{err}` would read only [`Manifest::unparseable_hint`] and pass
    /// while the sentence below it never left the process.
    #[test]
    fn legacy_role_spelling_is_refused_with_the_replacement_named() {
        let text = r#"
[repositories."github/acme/lib"]
type = "git"
url = "https://example.com/acme/lib.git"
branch = "main"
role = "primary"
"#;
        let err = Manifest::from_toml_str(text).unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains(&Role::legacy_spelling_hint()),
            "refusal should carry the migration sentence, got: {msg}"
        );
        assert!(
            msg.contains(&Role::Owned.to_string()),
            "refusal should name the replacement spelling, got: {msg}"
        );
        assert!(
            msg.contains("line 6"),
            "refusal should locate the offending line, got: {msg}"
        );
    }

    #[test]
    fn a_retired_lock_table_is_refused_as_retired_with_the_fix_named() {
        for table in ["[lock]\n", "[lock]\nforgo-tag-names = true\n"] {
            let err = Manifest::from_toml_str(table).unwrap_err();
            let msg = format!("{err:#}");
            assert!(
                msg.contains("`[lock]` table was retired")
                    && msg.contains("`rwv doctor --fix` removes it"),
                "refusal should say the table was retired and to delete it, got: {msg}"
            );
            assert!(
                !msg.contains("will not rewrite"),
                "a refusal that names its own repair does not say rwv will not rewrite, got: {msg}"
            );
        }
    }

    #[test]
    fn an_unrecognized_table_is_not_called_retired() {
        let err = Manifest::from_toml_str("[lok]\n").unwrap_err();
        assert!(!format!("{err:#}").contains("retired"));
    }

    /// Serialization is one-way: `Role::Owned` writes as `owned`, never
    /// `primary`. New manifests produced by the tool stay on the canonical
    /// spelling.
    #[test]
    fn role_owned_serializes_as_owned_not_primary() {
        assert_eq!(to_scalar(&Role::Owned), "owned");
    }

    #[test]
    fn vcs_type_serde_round_trip() {
        let restored: VcsType = from_scalar(&to_scalar(&VcsType::Git)).unwrap();
        assert_eq!(VcsType::Git, restored);
    }

    // ========================================================================
    // RepoPath helpers
    // ========================================================================

    #[test]
    fn repo_path_as_path() {
        let rp = RepoPath::new("github/acme/server").expect("known-safe literal");
        assert_eq!(rp.as_path(), Path::new("github/acme/server"));
    }

    // ========================================================================
    // RepoPath deserialize — separator validation
    // ========================================================================

    /// A valid forward-slash path must deserialize without error.
    #[test]
    fn repo_path_deserialize_forward_slash_accepted() {
        let rp: RepoPath = from_scalar("github/acme/server").unwrap();
        assert_eq!(rp.as_str(), "github/acme/server");
    }

    /// A path containing only a backslash must be rejected at parse time.
    #[test]
    fn repo_path_deserialize_backslash_rejected() {
        let result: Result<RepoPath, _> = from_scalar("github\\acme\\server");
        assert!(result.is_err(), "backslash path must be rejected");
        let msg = format!("{}", result.unwrap_err());
        assert!(
            msg.contains("backslash not allowed"),
            "error should mention 'backslash not allowed', got: {msg}"
        );
        assert!(
            msg.contains("forward slash"),
            "error should mention 'forward slash', got: {msg}"
        );
    }

    /// A mixed-slash path (forward and back) must also be rejected.
    #[test]
    fn repo_path_deserialize_mixed_slash_rejected() {
        let result: Result<RepoPath, _> = from_scalar("github/acme\\server");
        assert!(result.is_err(), "mixed-slash path must be rejected");
        let msg = format!("{}", result.unwrap_err());
        assert!(
            msg.contains("backslash not allowed"),
            "error should mention 'backslash not allowed', got: {msg}"
        );
    }

    /// Backslash rejection surfaces correctly when embedded as a table key
    /// in a full manifest, so users get a clear error rather than a generic one.
    #[test]
    fn repo_path_deserialize_backslash_rejected_in_manifest() {
        let text = r#"
[repositories."github\\acme\\server"]
type = "git"
url = "https://github.com/acme/server.git"
branch = "main"
role = "owned"
"#;
        let result = Manifest::from_toml_str(text);
        assert!(
            result.is_err(),
            "manifest with backslash key must be rejected"
        );
        let msg = format!("{:#}", result.unwrap_err());
        assert!(
            msg.contains("backslash not allowed"),
            "error should mention 'backslash not allowed', got: {msg}"
        );
    }

    /// An empty string is accepted — it is the degenerate case and current
    /// internal code never produces it; we preserve the prior (unchecked)
    /// behavior rather than adding a new restriction outside this spec's scope.
    #[test]
    fn repo_path_deserialize_empty_string_accepted() {
        let rp: RepoPath = from_scalar("").unwrap();
        assert_eq!(rp.as_str(), "");
    }

    /// Serialization of a RepoPath round-trips correctly.
    #[test]
    fn repo_path_serde_round_trip() {
        let rp = RepoPath::new("github/acme/server").expect("known-safe literal");
        let restored: RepoPath = from_scalar(&to_scalar(&rp)).unwrap();
        assert_eq!(rp, restored);
    }

    // ========================================================================
    // RepoPath::new — strict constructor invariant
    // ========================================================================

    /// `RepoPath::new` with a valid forward-slash path succeeds.
    #[test]
    fn repo_path_new_forward_slash_accepted() {
        let result = RepoPath::new("github/acme/server");
        assert!(result.is_ok(), "forward-slash path must succeed");
        assert_eq!(result.unwrap().as_str(), "github/acme/server");
    }

    /// `RepoPath::new` with a pure-backslash path returns Err with a clear message.
    #[test]
    fn repo_path_new_backslash_rejected() {
        let result = RepoPath::new("github\\acme\\server");
        assert!(result.is_err(), "backslash path must be rejected by new()");
        let msg = format!("{}", result.unwrap_err());
        assert!(
            msg.contains("backslash not allowed"),
            "error should mention 'backslash not allowed', got: {msg}"
        );
        assert!(
            msg.contains("forward slash"),
            "error should mention 'forward slash', got: {msg}"
        );
    }

    /// `RepoPath::new` with a mixed-slash path (both forward and back) also returns Err.
    #[test]
    fn repo_path_new_mixed_slash_rejected() {
        let result = RepoPath::new("github/acme\\server");
        assert!(
            result.is_err(),
            "mixed-slash path must be rejected by new()"
        );
        let msg = format!("{}", result.unwrap_err());
        assert!(
            msg.contains("backslash not allowed"),
            "error should mention 'backslash not allowed', got: {msg}"
        );
    }

    /// The error message from `RepoPath::new` and the serde Deserialize impl
    /// share the same wording — callers get a consistent diagnostic regardless
    /// of whether the value came from the manifest or internal code.
    #[test]
    fn repo_path_new_and_serde_produce_same_error_wording() {
        let new_msg = format!("{}", RepoPath::new("foo\\bar").unwrap_err());
        let serde_result: Result<RepoPath, _> = from_scalar("foo\\bar");
        let serde_msg = format!("{}", serde_result.unwrap_err());
        // Both messages must contain the canonical diagnostic phrase.
        assert!(
            new_msg.contains("backslash not allowed"),
            "new() error must mention 'backslash not allowed', got: {new_msg}"
        );
        assert!(
            serde_msg.contains("backslash not allowed"),
            "serde error must mention 'backslash not allowed', got: {serde_msg}"
        );
    }

    // ========================================================================
    // RepoPathError — typed error variants
    // ========================================================================

    /// `RepoPath::new` returns the typed `RepoPathError::Backslash` variant
    /// (not an opaque `anyhow::Error`) so callers can pattern-match.
    #[test]
    fn repo_path_error_backslash_variant_fires() {
        let err = RepoPath::new("github\\acme\\server").unwrap_err();
        assert!(
            matches!(err, RepoPathError::Backslash(_)),
            "expected RepoPathError::Backslash, got: {err:?}"
        );
    }

    /// The `Backslash` variant carries the offending input string.
    #[test]
    fn repo_path_error_backslash_carries_input() {
        let input = "github\\acme\\server";
        let err = RepoPath::new(input).unwrap_err();
        let RepoPathError::Backslash(s) = &err else {
            panic!("expected Backslash, got {err:?}");
        };
        assert_eq!(
            s, input,
            "Backslash variant should carry the original input string"
        );
    }

    /// `RepoPathError` implements `std::error::Error`, meaning `anyhow` can
    /// convert it automatically via `?` in `anyhow::Result`-returning callers.
    #[test]
    fn repo_path_error_implements_std_error() {
        fn assert_std_error<E: std::error::Error>(_: &E) {}
        let err = RepoPath::new("foo\\bar").unwrap_err();
        assert_std_error(&err);
    }

    /// The Display of `RepoPathError::Backslash` includes the offending path
    /// so users know exactly which value triggered the error.
    #[test]
    fn repo_path_error_display_includes_offending_path() {
        let input = "win\\style\\path";
        let msg = format!("{}", RepoPath::new(input).unwrap_err());
        assert!(
            msg.contains(input),
            "Display should include the offending path '{input}', got: {msg}"
        );
    }

    // ========================================================================
    // RepoPath::below — a location on disk named by its names
    // ========================================================================

    fn repo(text: &str) -> RepoPath {
        RepoPath::new(text).unwrap()
    }

    #[test]
    fn a_location_below_the_root_is_named_by_its_names_joined_with_slashes() {
        let root = std::env::temp_dir().join("w");
        let location = root.join("github").join("o").join("r");
        assert_eq!(RepoPath::below(&root, &location), Ok(repo("github/o/r")));
        assert_eq!(RepoPath::below(&location, &root), Err(BelowError::NotBelow));
        assert_eq!(
            RepoPath::below(&root, &root.join("a").join("..").join("b")),
            Err(BelowError::NotBelow),
            "a `..` on the way says nothing about where the location is"
        );
    }

    #[test]
    fn the_project_repos_key_is_refused_as_repo_path_new_refuses_it() {
        let root = std::env::temp_dir().join("w");
        assert_eq!(
            RepoPath::below(&root, &root.join("(project)")),
            Err(BelowError::Unspellable(UnspellableLocation::Rejected(
                RepoPathError::ProjectRepo
            )))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_backslash_in_a_unix_name_stays_part_of_the_name() {
        let root = Path::new("/w");
        assert_eq!(
            RepoPath::below(root, Path::new("/w/github/o/a\\b")),
            Err(BelowError::Unspellable(UnspellableLocation::Backslash(
                "a\\b".to_owned()
            ))),
            "`a\\b` is one name on Unix; read as `a/b` it names another directory"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_unicode_is_named_as_the_reason() {
        use std::os::unix::ffi::OsStrExt;
        let root = Path::new("/w");
        let name = std::ffi::OsStr::from_bytes(b"r\xff");
        let location = root.join("github/o").join(name);
        assert_eq!(
            RepoPath::below(root, &location),
            Err(BelowError::Unspellable(UnspellableLocation::NotUnicode(
                name.to_owned()
            )))
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_location_is_split_on_the_separators_the_host_writes() {
        let root = Path::new(r"C:\w");
        assert_eq!(
            RepoPath::below(root, Path::new(r"C:\w\github\o\r")),
            Ok(repo("github/o/r"))
        );
        assert_eq!(
            RepoPath::below(root, Path::new(r"C:\w\github/o\r")),
            Ok(repo("github/o/r"))
        );
    }

    // ========================================================================
    // ProjectName::new — parse-boundary validation
    // ========================================================================

    #[test]
    fn project_name_new_simple_accepted() {
        assert_eq!(ProjectName::new("web-app").unwrap().as_str(), "web-app");
    }

    /// A nested project's name carries its `/` — that character is not one of
    /// the rejected ones, and the projects tree nests to match.
    #[test]
    fn project_name_new_multi_segment_slash_accepted() {
        assert_eq!(
            ProjectName::new("chatly/web-app").unwrap().as_str(),
            "chatly/web-app"
        );
    }

    #[test]
    fn project_name_new_double_dash_rejected() {
        let err = ProjectName::new("p--x").unwrap_err();
        assert!(
            matches!(err, ProjectNameError::AmbiguousDelimiter(_)),
            "expected AmbiguousDelimiter, got: {err:?}"
        );
    }

    #[test]
    fn project_name_new_leading_dash_rejected() {
        assert!(ProjectName::new("-foo").is_err());
    }

    #[test]
    fn project_name_new_trailing_dash_rejected() {
        assert!(ProjectName::new("foo-").is_err());
    }

    #[test]
    fn project_name_new_empty_rejected() {
        let err = ProjectName::new("").unwrap_err();
        assert!(
            matches!(
                err,
                ProjectNameError::InvalidRef(crate::naming::RefNameError::Empty)
            ),
            "expected InvalidRef(Empty), got: {err:?}"
        );
    }

    #[test]
    fn project_name_new_git_illegal_char_rejected() {
        let err = ProjectName::new("foo bar").unwrap_err();
        assert!(
            matches!(err, ProjectNameError::InvalidRef(_)),
            "expected InvalidRef, got: {err:?}"
        );
    }

    #[test]
    fn project_name_deserialize_rejects_double_dash() {
        let result: Result<ProjectName, _> = from_scalar("p--x");
        assert!(result.is_err(), "double-dash project name must be rejected");
    }

    #[test]
    fn project_name_deserialize_accepts_multi_segment() {
        let name: ProjectName = from_scalar("chatly/web-app").unwrap();
        assert_eq!(name.as_str(), "chatly/web-app");
    }

    /// `ProjectName::new` and the serde `Deserialize` impl run the same
    /// validation, so a project name that reaches rwv through a manifest
    /// is refused just as reliably as one built in-process.
    #[test]
    fn project_name_new_and_serde_agree_on_rejection() {
        assert!(ProjectName::new("p--x").is_err());
        let via_serde: Result<ProjectName, _> = from_scalar("p--x");
        assert!(via_serde.is_err());
    }

    // ========================================================================
    // WorkweaveName::new — parse-boundary validation
    // ========================================================================

    #[test]
    fn workweave_name_new_simple_accepted() {
        assert_eq!(WorkweaveName::new("agent-42").unwrap().as_str(), "agent-42");
    }

    /// The vulnerability this type exists to close: a workweave named with a
    /// `/` mints an ephemeral ref name that [`crate::vcs::LegacyEphemeralRefName::claim`]
    /// would read as a *different* live workweave's pre-flat segmented ref.
    #[test]
    fn workweave_name_new_slash_rejected() {
        let err = WorkweaveName::new("feat-a/main").unwrap_err();
        assert!(
            matches!(err, WorkweaveNameError::Slash(_)),
            "expected Slash, got: {err:?}"
        );
    }

    #[test]
    fn workweave_name_new_double_dash_rejected() {
        let err = WorkweaveName::new("b--c").unwrap_err();
        assert!(
            matches!(err, WorkweaveNameError::AmbiguousDelimiter(_)),
            "expected AmbiguousDelimiter, got: {err:?}"
        );
    }

    #[test]
    fn workweave_name_new_leading_dash_rejected() {
        assert!(WorkweaveName::new("-foo").is_err());
    }

    #[test]
    fn workweave_name_new_trailing_dash_rejected() {
        assert!(WorkweaveName::new("foo-").is_err());
    }

    #[test]
    fn workweave_name_new_empty_rejected() {
        let err = WorkweaveName::new("").unwrap_err();
        assert!(
            matches!(
                err,
                WorkweaveNameError::InvalidRef(crate::naming::RefNameError::Empty)
            ),
            "expected InvalidRef(Empty), got: {err:?}"
        );
    }

    #[test]
    fn workweave_name_deserialize_rejects_slash() {
        let result: Result<WorkweaveName, _> = from_scalar("feat-a/main");
        assert!(
            result.is_err(),
            "slash-containing workweave name must be rejected"
        );
    }

    #[test]
    fn workweave_name_deserialize_rejects_double_dash() {
        let result: Result<WorkweaveName, _> = from_scalar("feat--v2--rc1");
        assert!(
            result.is_err(),
            "double-dash workweave name must be rejected"
        );
    }

    // ========================================================================
    // Project::from_dir edge cases
    // ========================================================================

    #[test]
    fn project_from_dir_no_manifest() {
        let dir = crate::tempdir().unwrap();
        let result = Project::from_dir(dir.path(), ProjectName::new("proj").unwrap());
        assert!(result.is_err());
        let msg = format!("{:#}", result.unwrap_err());
        assert!(
            msg.contains(Manifest::FILE_NAME),
            "error should name the missing file: {msg}"
        );
    }

    #[test]
    fn project_from_dir_manifest_only_no_lock() {
        let dir = crate::tempdir().unwrap();
        // A tempdir's own name (e.g. `.tmpXXXXXX`) is not a valid project
        // name (leading `.`), and `Project::from_dir` now enforces that even
        // on the no-`projects/`-ancestor fallback — so tests exercising this
        // loader nest under a plain-named subdirectory instead.
        let project_dir = dir.path().join("proj");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::write(project_dir.join(Manifest::FILE_NAME), MINIMAL_MANIFEST).unwrap();

        let project = Project::from_dir(&project_dir, ProjectName::new("proj").unwrap()).unwrap();
        assert!(project.lock.is_none());
        assert_eq!(project.manifest.repositories.len(), 1);
        assert_eq!(project.dir, project_dir);
    }

    /// The loader reads two files, so its error has to say which one broke —
    /// naming the one that parsed cleanly sends the operator to edit a healthy
    /// file.
    #[test]
    fn project_from_dir_bad_lock_errors() {
        let dir = crate::tempdir().unwrap();
        std::fs::write(dir.path().join(Manifest::FILE_NAME), MINIMAL_MANIFEST).unwrap();
        std::fs::write(dir.path().join(LockFile::FILE_NAME), "{{bad").unwrap();

        let result = Project::from_dir(dir.path(), ProjectName::new("proj").unwrap());
        assert!(result.is_err());
        let msg = format!("{:#}", result.unwrap_err());
        assert!(
            msg.contains(LockFile::FILE_NAME),
            "error should name the lock: {msg}"
        );
        assert!(
            !msg.contains(Manifest::FILE_NAME),
            "error must not name the manifest, which parsed: {msg}"
        );
    }

    // ========================================================================
    // Project::from_dir_skip_lock — lockless recovery-path loader
    // ========================================================================
    //
    // The strict loader (from_dir) must fail on all three failure modes;
    // the lockless loader must succeed on all three, returning lock: None.

    /// Conflict markers in rwv.lock are the primary symptom.
    /// from_dir fails; from_dir_skip_lock returns a usable project.
    #[test]
    fn project_from_dir_skip_lock_succeeds_with_conflict_markers() {
        let dir = crate::tempdir().unwrap();
        // See project_from_dir_manifest_only_no_lock: nest under a
        // plain-named subdirectory so the derived project name is valid.
        let project_dir = dir.path().join("proj");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::write(project_dir.join(Manifest::FILE_NAME), MINIMAL_MANIFEST).unwrap();
        let conflict_content = "\
<<<<<<< HEAD\nworkweave: hotfix\nrepositories: {}\n=======\nrepositories: {}\n>>>>>>> abc1234\n";
        std::fs::write(project_dir.join("rwv.lock"), conflict_content).unwrap();

        // Strict loader must fail.
        assert!(
            Project::from_dir(&project_dir, ProjectName::new("proj").unwrap()).is_err(),
            "from_dir must fail when rwv.lock contains conflict markers"
        );

        // Lockless loader must succeed and return lock: None.
        let project =
            Project::from_dir_skip_lock(&project_dir, ProjectName::new("proj").unwrap()).unwrap();
        assert!(
            project.lock.is_none(),
            "from_dir_skip_lock must return lock: None regardless of rwv.lock content"
        );
        assert_eq!(
            project.manifest.repositories.len(),
            1,
            "manifest should still be loaded"
        );
    }

    /// rwv.lock is missing entirely.
    /// from_dir succeeds with lock: None; from_dir_skip_lock also succeeds.
    #[test]
    fn project_from_dir_skip_lock_succeeds_with_missing_lock() {
        let dir = crate::tempdir().unwrap();
        // See project_from_dir_manifest_only_no_lock: nest under a
        // plain-named subdirectory so the derived project name is valid.
        let project_dir = dir.path().join("proj");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::write(project_dir.join(Manifest::FILE_NAME), MINIMAL_MANIFEST).unwrap();
        // No rwv.lock written.

        let project =
            Project::from_dir_skip_lock(&project_dir, ProjectName::new("proj").unwrap()).unwrap();
        assert!(
            project.lock.is_none(),
            "from_dir_skip_lock must return lock: None when rwv.lock is absent"
        );
        assert_eq!(project.manifest.repositories.len(), 1);
    }

    /// rwv.lock exists but is empty (zero bytes).
    /// from_dir fails (an empty file has no `repositories`, so it is not a LockFile);
    /// from_dir_skip_lock succeeds.
    #[test]
    fn project_from_dir_skip_lock_succeeds_with_empty_lock() {
        let dir = crate::tempdir().unwrap();
        // See project_from_dir_manifest_only_no_lock: nest under a
        // plain-named subdirectory so the derived project name is valid.
        let project_dir = dir.path().join("proj");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::write(project_dir.join(Manifest::FILE_NAME), MINIMAL_MANIFEST).unwrap();
        std::fs::write(project_dir.join("rwv.lock"), "").unwrap();

        // Strict loader must fail on an empty file.
        assert!(
            Project::from_dir(&project_dir, ProjectName::new("proj").unwrap()).is_err(),
            "from_dir must fail when rwv.lock is empty"
        );

        // Lockless loader must succeed.
        let project =
            Project::from_dir_skip_lock(&project_dir, ProjectName::new("proj").unwrap()).unwrap();
        assert!(
            project.lock.is_none(),
            "from_dir_skip_lock must return lock: None when rwv.lock is empty"
        );
        assert_eq!(project.manifest.repositories.len(), 1);
    }

    /// No rwv.toml either — from_dir_skip_lock must still fail (manifest is required).
    #[test]
    fn project_from_dir_skip_lock_fails_without_manifest() {
        let dir = crate::tempdir().unwrap();
        // Neither rwv.toml nor rwv.lock is present.

        let result = Project::from_dir_skip_lock(dir.path(), ProjectName::new("proj").unwrap());
        assert!(result.is_err());
        let msg = format!("{:#}", result.unwrap_err());
        assert!(
            msg.contains(Manifest::FILE_NAME),
            "error should name the missing file: {msg}"
        );
    }

    /// The loaded identity is the caller's, and the directory has no vote.
    ///
    /// Pinned with a name that deliberately disagrees with the directory's own
    /// basename: while the name was re-derived from the path, this assertion
    /// could not have held at all.
    ///
    /// **This is a structural pin, and deliberately not a behavioral one.**
    /// Taking the name as a parameter changed no output on any reachable
    /// input — that was measured, not assumed. Every caller already held the
    /// name and rendered the directory from it, so for a name the derivation
    /// got right the two agree; and for the one class it got wrong, the
    /// discovery walk mis-derives the name before any loader is reached, so
    /// nothing downstream ever saw the difference. What this test guards is
    /// therefore the shape rather than a symptom: that a second source for
    /// the identity does not reappear here. The class the derivation gets
    /// wrong is a separate defect, in the walk, with its own end-to-end pin.
    #[test]
    fn from_dir_returns_the_name_it_was_given_not_one_read_off_the_path() {
        let base = crate::tempdir().unwrap();
        let project_dir = base.path().join("projects").join("on-disk-basename");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::write(project_dir.join(Manifest::FILE_NAME), MINIMAL_MANIFEST).unwrap();

        let declared = ProjectName::new("chatly/web-app").unwrap();

        let project = Project::from_dir(&project_dir, declared.clone()).unwrap();
        assert_eq!(project.name, declared);

        let lockless = Project::from_dir_skip_lock(&project_dir, declared.clone()).unwrap();
        assert_eq!(lockless.name, declared);
    }

    // ========================================================================
    // Empty-repos manifest
    // ========================================================================

    #[test]
    fn manifest_empty_repositories() {
        let m: Manifest = Manifest::from_toml_str("[repositories]\n").unwrap();
        assert!(m.repositories.is_empty());
        assert!(m.integrations.is_empty());
    }

    #[test]
    fn lock_empty_repositories() {
        let json = r#"{"repositories": {}}"#;
        let lock: LockFile = serde_json::from_str(json).unwrap();
        assert!(lock.repositories.is_empty());
    }

    // ========================================================================
    // Manifest::edit_file — durable publish
    // ========================================================================

    /// Atomicity, pinned by the mechanism rather than by hoping: an overwrite
    /// replaces `rwv.toml` by `rename(2)`, so the target's inode changes and no
    /// reader can ever catch a partial write. The pre-fix `std::fs::write`
    /// would keep the inode — and would be observable half-written.
    ///
    /// Not gated because its subject is Unix — replace-by-rename is the
    /// invariant this rests on, and it holds on any platform. Gated because the
    /// INSTRUMENT is unverified: this proves the replacement by watching the
    /// inode change, and whether NTFS gives a renamed-over file a new file
    /// index is not something this repository can check.
    #[test]
    #[cfg(unix)]
    fn manifest_write_replaces_by_rename_not_in_place() {
        use std::os::unix::fs::MetadataExt;

        let dir = crate::tempdir().unwrap();
        let path = dir.path().join(Manifest::FILE_NAME);

        std::fs::write(&path, MINIMAL_MANIFEST).unwrap();
        let first_inode = std::fs::metadata(&path).unwrap().ino();

        let second: Manifest = Manifest::from_toml_str(VALID_MANIFEST).unwrap();
        Manifest::edit_file(&path, |m| *m = second).unwrap();
        assert_ne!(
            std::fs::metadata(&path).unwrap().ino(),
            first_inode,
            "rwv.toml must be replaced by rename, not rewritten in place"
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("github/acme/client"),
            "the new content must have landed, got: {text}"
        );

        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp."))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
    }

    /// A write that fails partway must not touch `rwv.toml` at all: the
    /// operator's prior content has to survive exactly as it was. A read-only
    /// directory forces the failure at the earliest point `durable_file::replace`
    /// can hit one — its temp file needs `O_CREAT` on a fresh name, which the
    /// directory refuses — while leaving the existing `rwv.toml` itself
    /// writable. That is the same asymmetry a crash mid-write exploits:
    /// truncating an already-existing, already-permitted file needs no
    /// directory permission at all, so the pre-fix `std::fs::write` would sail
    /// through this and clobber the operator's manifest instead of failing.
    ///
    /// Not gated because its subject is Unix — a failed write must not damage
    /// the prior content on any platform. Gated on the obstruction: a Windows
    /// read-only directory attribute does not stop a file being created inside
    /// it, so the write would succeed, and this would go red against correct
    /// code rather than pass vacuously.
    #[test]
    #[cfg(unix)]
    fn manifest_write_failure_leaves_prior_content_recoverable() {
        use std::os::unix::fs::PermissionsExt;

        let dir = crate::tempdir().unwrap();
        let path = dir.path().join(Manifest::FILE_NAME);

        std::fs::write(&path, MINIMAL_MANIFEST).unwrap();
        let original_text = std::fs::read_to_string(&path).unwrap();

        let writable_perms = std::fs::metadata(dir.path()).unwrap().permissions();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();

        let next: Manifest = Manifest::from_toml_str(VALID_MANIFEST).unwrap();
        let result = Manifest::edit_file(&path, |m| *m = next);

        std::fs::set_permissions(dir.path(), writable_perms).unwrap();

        assert!(
            result.is_err(),
            "a write into a read-only directory must fail, not silently succeed"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            original_text,
            "a failed write must leave the operator's manifest exactly as it was"
        );
    }

    // ========================================================================
    // WorkweaveConfig serde
    // ========================================================================

    #[test]
    fn workweave_config_serde_round_trip() {
        let original = WorkweaveConfig {
            link: vec!["target/".to_string(), ".cargo/registry".to_string()],
            copy: vec![".env".to_string(), ".vscode/settings.json".to_string()],
            disposable: vec!["notes".to_string()],
        };
        let text = toml::to_string(&original).unwrap();
        let restored: WorkweaveConfig = toml::from_str(&text).unwrap();
        assert_eq!(original, restored);
    }

    #[test]
    fn manifest_with_workweave_section() {
        let text = r#"
[repositories."github/acme/server"]
type = "git"
url = "https://github.com/acme/server.git"
branch = "main"
role = "owned"

[workweave]
link = ["target/"]
copy = [".env"]
"#;
        let m: Manifest = Manifest::from_toml_str(text).unwrap();
        let ww = m.workweave.expect("workweave should be Some");
        assert_eq!(ww.link, vec!["target/"]);
        assert_eq!(ww.copy, vec![".env"]);
    }

    #[test]
    fn manifest_without_workweave_section() {
        let m: Manifest = Manifest::from_toml_str(VALID_MANIFEST).unwrap();
        assert!(m.workweave.is_none());
    }

    // ========================================================================
    // Project::from_dir with a lock present
    // ========================================================================

    #[test]
    fn project_from_dir_with_lock() {
        let dir = crate::tempdir().unwrap();
        // See project_from_dir_manifest_only_no_lock: nest under a
        // plain-named subdirectory so the derived project name is valid.
        let project_dir = dir.path().join("proj");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::write(project_dir.join(Manifest::FILE_NAME), VALID_MANIFEST).unwrap();
        std::fs::write(project_dir.join("rwv.lock"), VALID_LOCK).unwrap();

        let project = Project::from_dir(&project_dir, ProjectName::new("proj").unwrap()).unwrap();
        assert!(project.lock.is_some());
        let lock = project.lock.unwrap();
        assert_eq!(lock.repositories.len(), 1);
    }

    // ========================================================================
    // Manifest accessor methods — iter_repo_paths / get_entry / iter_entries
    // ========================================================================

    // -- iter_repo_paths ------------------------------------------------------

    #[test]
    fn a_file_with_no_repositories_key_is_no_manifest_and_a_bare_one_has_no_members() {
        for text in [
            "",
            "# header only\n",
            "history = \"merge\"\n",
            "[integrations]\n",
        ] {
            assert!(Manifest::from_toml_str(text).is_err(), "{text:?}");
        }
        assert!(Manifest::from_toml_str("[repositories]\n")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn iter_repo_paths_empty_manifest() {
        let m: Manifest = Manifest::from_toml_str("[repositories]\n").unwrap();
        let paths: Vec<_> = m.iter_repo_paths().collect();
        assert!(paths.is_empty());
    }

    #[test]
    fn iter_repo_paths_single_repo() {
        let m: Manifest = Manifest::from_toml_str(MINIMAL_MANIFEST).unwrap();
        let paths: Vec<_> = m.iter_repo_paths().collect();
        assert_eq!(paths.len(), 1);
        assert_eq!(
            paths[0],
            &RepoPath::new("github/acme/server").expect("known-safe literal")
        );
    }

    #[test]
    fn iter_repo_paths_multi_repo_sorted() {
        // VALID_MANIFEST has two repos; BTreeMap keeps them in sorted order.
        let m: Manifest = Manifest::from_toml_str(VALID_MANIFEST).unwrap();
        let paths: Vec<_> = m.iter_repo_paths().collect();
        assert_eq!(paths.len(), 2);
        // BTreeMap guarantees ascending key order.
        assert!(paths[0] < paths[1], "paths should be in sorted order");
        // Both repos present.
        let path_strs: Vec<&str> = paths.iter().map(|p| p.as_str()).collect();
        assert!(path_strs.contains(&"github/acme/server"));
        assert!(path_strs.contains(&"github/acme/client"));
    }

    // -- get_entry ------------------------------------------------------------

    #[test]
    fn get_entry_empty_manifest_returns_none() {
        let m: Manifest = Manifest::from_toml_str("[repositories]\n").unwrap();
        let result = m.get_entry(&RepoPath::new("github/acme/server").expect("known-safe literal"));
        assert!(result.is_none());
    }

    #[test]
    fn get_entry_present_returns_some() {
        let m: Manifest = Manifest::from_toml_str(MINIMAL_MANIFEST).unwrap();
        let entry = m.get_entry(&RepoPath::new("github/acme/server").expect("known-safe literal"));
        assert!(entry.is_some());
        let entry = entry.unwrap();
        assert_eq!(entry.role, Role::Owned);
        assert_eq!(
            entry.branch,
            TrackingRef::parse(crate::vcs::RawRefName::new("main")).unwrap()
        );
    }

    #[test]
    fn get_entry_absent_path_returns_none() {
        let m: Manifest = Manifest::from_toml_str(MINIMAL_MANIFEST).unwrap();
        let result =
            m.get_entry(&RepoPath::new("github/acme/nonexistent").expect("known-safe literal"));
        assert!(result.is_none());
    }

    #[test]
    fn get_entry_multi_repo_each_lookup() {
        let m: Manifest = Manifest::from_toml_str(VALID_MANIFEST).unwrap();
        let server = m.get_entry(&RepoPath::new("github/acme/server").expect("known-safe literal"));
        let client = m.get_entry(&RepoPath::new("github/acme/client").expect("known-safe literal"));
        assert!(server.is_some());
        assert!(client.is_some());
        assert_eq!(server.unwrap().role, Role::Owned);
        assert_eq!(client.unwrap().role, Role::Fork);
    }

    // -- iter_entries ---------------------------------------------------------

    #[test]
    fn iter_entries_empty_manifest() {
        let m: Manifest = Manifest::from_toml_str("[repositories]\n").unwrap();
        let entries: Vec<_> = m.iter_entries().collect();
        assert!(entries.is_empty());
    }

    #[test]
    fn iter_entries_single_repo() {
        let m: Manifest = Manifest::from_toml_str(MINIMAL_MANIFEST).unwrap();
        let entries: Vec<_> = m.iter_entries().collect();
        assert_eq!(entries.len(), 1);
        let (path, entry) = entries[0];
        assert_eq!(
            path,
            &RepoPath::new("github/acme/server").expect("known-safe literal")
        );
        assert_eq!(entry.role, Role::Owned);
    }

    #[test]
    fn iter_entries_multi_repo_all_present() {
        let m: Manifest = Manifest::from_toml_str(VALID_MANIFEST).unwrap();
        let entries: Vec<_> = m.iter_entries().collect();
        assert_eq!(entries.len(), 2);
        // Paths reported by iter_entries must match iter_repo_paths.
        let paths_from_entries: Vec<&RepoPath> = entries.iter().map(|(p, _)| *p).collect();
        let paths_direct: Vec<&RepoPath> = m.iter_repo_paths().collect();
        assert_eq!(paths_from_entries, paths_direct);
    }

    #[test]
    fn iter_entries_consistent_with_get_entry() {
        // Every (path, entry) pair from iter_entries must agree with get_entry.
        let m: Manifest = Manifest::from_toml_str(VALID_MANIFEST).unwrap();
        for (path, entry) in m.iter_entries() {
            let looked_up = m
                .get_entry(path)
                .expect("get_entry must find iter_entries path");
            // Compare a stable field to confirm it's the same entry.
            assert_eq!(entry.role, looked_up.role);
            assert_eq!(entry.branch, looked_up.branch);
        }
    }

    // -- len / is_empty -------------------------------------------------------

    #[test]
    fn len_empty_manifest() {
        let m: Manifest = Manifest::from_toml_str("[repositories]\n").unwrap();
        assert_eq!(m.len(), 0);
    }

    #[test]
    fn len_single_repo() {
        let m: Manifest = Manifest::from_toml_str(MINIMAL_MANIFEST).unwrap();
        assert_eq!(m.len(), 1);
    }

    #[test]
    fn len_multi_repo() {
        let m: Manifest = Manifest::from_toml_str(VALID_MANIFEST).unwrap();
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn is_empty_empty_manifest() {
        let m: Manifest = Manifest::from_toml_str("[repositories]\n").unwrap();
        assert!(m.is_empty());
    }

    #[test]
    fn is_empty_single_repo() {
        let m: Manifest = Manifest::from_toml_str(MINIMAL_MANIFEST).unwrap();
        assert!(!m.is_empty());
    }

    #[test]
    fn is_empty_multi_repo() {
        let m: Manifest = Manifest::from_toml_str(VALID_MANIFEST).unwrap();
        assert!(!m.is_empty());
    }

    // ========================================================================
    // Unknown keys at every depth
    // ========================================================================

    /// A misspelled top-level table is rejected with the offending key name,
    /// its line, and the nearest accepted spelling: `[integratoins]` instead
    /// of `[integrations]`.
    ///
    /// Rendered `{err:#}` because that is what surfaces this error to an
    /// operator; `{err}` would read only [`Manifest::unparseable_hint`].
    #[test]
    fn misspelled_table_is_refused_with_key_line_and_suggestion() {
        let text = "[repositories]\n\n[integratoins]\nenabled = true\n";
        let err = Manifest::from_toml_str(text).unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("integratoins"),
            "refusal must name the offending key, got: {msg}"
        );
        assert!(
            msg.contains("line 3"),
            "refusal must locate the offending line, got: {msg}"
        );
        assert!(
            msg.contains("did you mean `integrations`"),
            "refusal must suggest the nearest accepted spelling, got: {msg}"
        );
    }

    /// `[workweve]` is a one-character typo of `workweave` — refuse with
    /// the nearest spelling.
    #[test]
    fn misspelled_workweave_table_is_refused_with_suggestion() {
        let text = "[repositories]\n\n[workweve]\nlink = []\n";
        let err = Manifest::from_toml_str(text).unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("workweve"),
            "refusal must name the offending key, got: {msg}"
        );
        assert!(
            msg.contains("did you mean `workweave`"),
            "refusal must suggest the nearest accepted spelling, got: {msg}"
        );
    }

    /// A correct manifest parses without error regardless of which top-level
    /// tables are present.
    #[test]
    fn correct_manifest_with_all_sections_parses() {
        let text = r#"
[repositories."github/acme/server"]
type = "git"
url = "https://github.com/acme/server.git"
branch = "main"
role = "owned"

[integrations.cargo-workspace]
enabled = true

[workweave]
link = ["target/"]
"#;
        let m = Manifest::from_toml_str(text).unwrap();
        assert_eq!(m.len(), 1);
        assert!(m.workweave.is_some());
        assert_eq!(m.integrations.len(), 1);
    }

    /// A key the integration does not read is refused at parse, as an unknown
    /// top-level key is: the key, its table, its line and the nearest
    /// accepted spelling. `hide-dotfile` was silently ignored, leaving the
    /// setting it misspells at its default.
    #[test]
    fn an_unknown_integration_key_is_refused_with_table_line_and_suggestion() {
        let text = "[repositories]\n\n[integrations.vscode-workspace]\nhide-dotfile = false\n";
        let err = Manifest::from_toml_str(text).unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("`hide-dotfile` in `[integrations.vscode-workspace]` at line 4"),
            "refusal must name the key and its table, got: {msg}"
        );
        assert!(
            msg.contains("line 4"),
            "refusal must locate the offending line, got: {msg}"
        );
        assert!(
            msg.contains("did you mean `hide-dotfiles`"),
            "refusal must suggest the nearest accepted spelling, got: {msg}"
        );
        assert!(
            msg.contains("`rwv doctor --fix --drop-unknown-keys` removes it")
                && msg.contains("`rwv integration set vscode-workspace hide-dotfiles 'false'`"),
            "refusal must name the repair and the setter filled with the value written, got: {msg}"
        );
        assert!(
            !msg.contains("top-level"),
            "the key is not a top-level one, got: {msg}"
        );
    }

    /// `enabled` takes `true` or `false` and nothing else: `"false"` read as
    /// absent left the integration running that the operator had switched
    /// off. The refusal names the key, the integration's table, the two values
    /// it takes and the line of the value, and carries the remedy every parse
    /// failure carries.
    #[test]
    fn an_enabled_that_is_not_true_or_false_is_refused_at_load() {
        for value in ["\"false\"", "\"no\"", "0", "1", "[true]", "{ on = true }"] {
            let text =
                format!("[repositories]\n\n[integrations.cargo-workspace]\nenabled = {value}\n");
            let err = Manifest::from_toml_str(&text).unwrap_err();
            let msg = format!("{err:#}");
            assert!(
                msg.contains("`enabled` in `[integrations.cargo-workspace]`"),
                "refusal of `enabled = {value}` must name the key and its table, got: {msg}"
            );
            assert!(
                msg.contains("expected `true` or `false`"),
                "refusal of `enabled = {value}` must say what the key takes, got: {msg}"
            );
            assert!(
                msg.contains("line 4"),
                "refusal of `enabled = {value}` must locate the value, got: {msg}"
            );
            assert!(
                msg.contains(&Manifest::unparseable_hint()),
                "refusal of `enabled = {value}` must carry the remedy of any parse failure, got: {msg}"
            );
        }
    }

    /// The refusal names the table the value sits in, not one integration's.
    #[test]
    fn the_enabled_refusal_names_the_integration_it_was_written_under() {
        let text = "[repositories]\n\n[integrations.gita]\nenabled = \"true\"\n";
        let msg = format!("{:#}", Manifest::from_toml_str(text).unwrap_err());
        assert!(
            msg.contains("`enabled` in `[integrations.gita]`"),
            "got: {msg}"
        );
    }

    /// An integration that reads no settings accepts only the framework keys.
    #[test]
    fn an_integration_without_settings_or_an_install_hook_refuses_any_key_but_enabled() {
        let text = "[repositories]\n\n[integrations.gita]\nenabled = true\ngroups = \"role\"\n";
        let err = Manifest::from_toml_str(text).unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("`groups` in `[integrations.gita]` at line 5")
                && msg.contains("a typo, or written by a newer rwv"),
            "got: {msg}"
        );
    }

    /// A table named for no integration is refused: its `enabled = false`
    /// would otherwise leave the integration it misspells running.
    #[test]
    fn an_unknown_integration_name_is_refused_with_the_nearest_name() {
        let text = "[repositories]\n\n[integrations.vscode-workspaces]\nenabled = false\n";
        let err = Manifest::from_toml_str(text).unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("`vscode-workspaces` at line 3"),
            "refusal must name the table, got: {msg}"
        );
        assert!(msg.contains("line 3"), "got: {msg}");
        assert!(
            msg.contains("did you mean `vscode-workspace`"),
            "got: {msg}"
        );
    }

    /// Every key a built-in integration reads still parses — listed here by
    /// hand, so a broken read of the settings types is a red here rather than
    /// a refusal of valid manifests.
    #[test]
    fn every_key_an_integration_reads_is_accepted() {
        let text = r#"
[repositories]

[integrations.npm-workspaces]
enabled = false

[integrations.pnpm-workspaces]
enabled = true

[integrations.go-work]
enabled = true
go-version = "1.22"

[integrations.uv-workspace]
enabled = true

[integrations.cargo-workspace]
enabled = true
exclude = ["github/acme/nested"]
patch = "derived"
patch-surface = "cargo-config"
workspace-package = true
rustc-wrapper = "sccache"

[integrations.cargo-workspace.members."github/acme/multi"]
include = ["daemon"]
exclude = ["fuzz"]

[integrations.gita]
enabled = true

[integrations.vscode-workspace]
enabled = true
hide-dotfiles = false

[integrations.static-files]
enabled = true
files = ["turbo.json", { path = ".beads", from = "primary" }]
"#;
        let m = Manifest::from_toml_str(text).unwrap_or_else(|e| panic!("{e:#}"));
        assert_eq!(m.integrations.len(), 8);
        let cargo: CargoWorkspaceConfig = m.integrations["cargo-workspace"].settings().unwrap();
        assert_eq!(cargo.members["github/acme/multi"].include, vec!["daemon"]);
    }

    #[test]
    fn an_unknown_key_in_a_cargo_member_spec_refuses_the_load_naming_the_key_it_is_near() {
        let text = "[repositories]\n\n\
                    [integrations.cargo-workspace.members.\"github/acme/multi\"]\n\
                    incldue = [\"daemon\"]\n";
        let err = Manifest::from_toml_str(text).unwrap_err();
        let unknown = err
            .downcast_ref::<UnknownManifestKeys>()
            .unwrap_or_else(|| panic!("{err:#}"));
        assert_eq!(
            unknown.keys[0].place,
            KeyPlace::Nested("integrations.cargo-workspace.members.\"github/acme/multi\"".into())
        );
        assert_eq!(unknown.keys[0].nearest().as_deref(), Some("include"));
    }

    const EVERY_TABLE: &str = r#"
history = "linear"

[repositories."github/acme/app"]
type = "git"
url = "https://github.com/acme/app.git"
branch = "main"
role = "owned"
recurse-submodules = false
history = "merge"

[workweave]
link = [".env"]
copy = [".cache"]
disposable = ["scratch"]

[integrations.npm-workspaces]
locked = true

[integrations.pnpm-workspaces]
locked = true

[integrations.go-work]
go-version = "1.22"

[integrations.uv-workspace]
locked = true

[integrations.cargo-workspace]
exclude = ["github/acme/nested"]

[integrations.cargo-workspace.members."github/acme/multi"]
include = ["daemon"]

[integrations.gita]
enabled = true

[integrations.vscode-workspace]
hide-dotfiles = false

[integrations.static-files]
files = ["turbo.json", { path = ".beads", from = "primary" }]
"#;

    fn table_paths(item: &toml_edit::Item, at: census::KeyPath, out: &mut Vec<census::KeyPath>) {
        if let Some(table) = item.as_table_like() {
            out.push(at.clone());
            for (key, child) in table.iter() {
                let mut below = at.clone();
                below.push(census::Segment::Key(key.to_owned()));
                table_paths(child, below, out);
            }
        } else if let Some(items) = item.as_array() {
            for (index, value) in items.iter().enumerate() {
                let mut below = at.clone();
                below.push(census::Segment::Index(index));
                table_paths(&toml_edit::Item::Value(value.clone()), below, out);
            }
        }
    }

    /// Every table of a manifest that holds every table the schema has, a
    /// struct or a map, given one key nothing reads: none of them loads.
    #[test]
    fn a_key_nothing_reads_refuses_the_load_in_every_table_at_every_depth() {
        let builtin = crate::integrations::builtin_integrations();
        let full = Manifest::from_toml_str(EVERY_TABLE).unwrap_or_else(|e| panic!("{e:#}"));
        for integration in &builtin {
            assert!(
                full.integrations.contains_key(integration.name()),
                "the fixture must hold a table for {}",
                integration.name()
            );
        }
        let document: toml_edit::DocumentMut = EVERY_TABLE.parse().unwrap();
        let mut paths = Vec::new();
        table_paths(document.as_item(), Vec::new(), &mut paths);
        let mut named = 0;
        for path in &paths {
            let mut probed = document.clone();
            let mut item = probed.as_item_mut();
            for segment in path {
                item = match segment {
                    census::Segment::Key(key) => item.get_mut(key.as_str()).unwrap(),
                    census::Segment::Index(index) => item.get_mut(*index).unwrap(),
                };
            }
            item.as_table_like_mut()
                .unwrap()
                .insert("bogus-key", toml_edit::value(true));
            let text = probed.to_string();
            let err = match Manifest::from_toml_str(&text) {
                Err(err) => err,
                Ok(loaded) => {
                    let [census::Segment::Key(top), census::Segment::Key(name), _, ..] =
                        path.as_slice()
                    else {
                        panic!("`bogus-key` in `{}` loaded:\n{text}", census::spelled(path));
                    };
                    assert_eq!(top, "integrations");
                    let integration = builtin.iter().find(|i| i.name() == name).unwrap();
                    let census = std::cell::RefCell::new(census::Census::default());
                    let settings = toml::Value::Table(loaded.integrations[name].settings.clone());
                    assert!(
                        integration
                            .settings_schema()
                            .read(census::Walk::new(settings, Vec::new(), &census))
                            .is_err(),
                        "`bogus-key` in `{}` loaded and its settings read:\n{text}",
                        census::spelled(path)
                    );
                    continue;
                }
            };
            if err
                .downcast_ref::<UnknownManifestKeys>()
                .is_some_and(|unknown| unknown.keys.iter().any(|key| key.key == "bogus-key"))
            {
                named += 1;
            }
        }
        assert!(
            named + 3 >= paths.len(),
            "only the maps may refuse it as something else: {named} of {}",
            paths.len()
        );
    }

    #[test]
    fn a_typo_in_workweave_names_the_key_and_the_verb_it_meant() {
        let text = "[repositories]\n\n[workweave]\nlinkk = [\".env\"]\n";
        let err = Manifest::from_toml_str(text).unwrap_err();
        let unknown = err
            .downcast_ref::<UnknownManifestKeys>()
            .unwrap_or_else(|| panic!("{err:#}"));
        assert_eq!(unknown.keys[0].place, KeyPlace::Workweave);
        assert_eq!(unknown.keys[0].nearest().as_deref(), Some("link"));
        assert_eq!(
            unknown.keys[0].setter().as_deref(),
            Some("rwv workweave set-link .env")
        );
        let said = format!("{err:#}");
        assert!(
            said.contains("`linkk` in `[workweave]` at line 4 (did you mean `link`?)")
                && said.contains("a typo, or written by a newer rwv than this one"),
            "{said}"
        );
    }

    #[test]
    fn a_typo_in_a_member_entry_names_the_verb_it_meant() {
        let text = "[repositories.\"github/acme/app\"]\ntype = \"git\"\n\
                    url = \"https://github.com/acme/app.git\"\nbranch = \"main\"\n\
                    role = \"owned\"\nbranh = \"dev\"\n";
        let err = Manifest::from_toml_str(text).unwrap_err();
        let unknown = err
            .downcast_ref::<UnknownManifestKeys>()
            .unwrap_or_else(|| panic!("{err:#}"));
        assert_eq!(
            unknown.keys[0].place,
            KeyPlace::Member("github/acme/app".into())
        );
        assert_eq!(
            unknown.keys[0].setter().as_deref(),
            Some("rwv member set-branch github/acme/app dev")
        );
    }

    #[test]
    fn install_is_refused_for_an_integration_with_no_install_hook() {
        let text = "[repositories]\n\n[integrations.gita]\ninstall = false\n";
        let err = Manifest::from_toml_str(text).unwrap_err();
        let unknown = err
            .downcast_ref::<UnknownManifestKeys>()
            .unwrap_or_else(|| panic!("{err:#}"));
        assert_eq!(unknown.keys[0].key, "install");
        assert_eq!(unknown.keys[0].place, KeyPlace::Integration("gita".into()));
    }

    #[test]
    fn dropping_unknown_keys_reaches_a_table_nested_in_an_array_and_keeps_the_rest() {
        let text = "[repositories]\n\n[integrations.static-files]\n\
                    files = [\"a.md\", { path = \".beads\", frm = \"primary\" }]\n";
        let (dropped, removed) = drop_unknown_keys(text).expect("the key is dropped");
        assert_eq!(removed.len(), 1);
        assert_eq!(
            removed[0].place,
            KeyPlace::Nested("integrations.static-files.files[1]".into())
        );
        assert_eq!(
            dropped,
            "[repositories]\n\n[integrations.static-files]\n\
             files = [\"a.md\", { path = \".beads\"}]\n"
        );
        Manifest::from_toml_str(&dropped).unwrap_or_else(|e| panic!("{e:#}"));
    }

    #[test]
    fn a_lock_field_this_rwv_does_not_read_is_refused_as_a_newer_rwvs_at_either_level() {
        let entry = r#""github/acme/app": {"type": "git", "url": "https://github.com/acme/app.git", "version": "0123456789012345678901234567890123456789""#;
        for (text, named) in [
            (
                format!(r#"{{"repositories": {{{entry}, "shallow": true}}}}}}"#),
                "`shallow` in the entry for github/acme/app",
            ),
            (
                format!(r#"{{"repositories": {{{entry}}}}}, "format": 2}}"#),
                "`format`",
            ),
        ] {
            let said = format!("{:#}", LockFile::from_json_str(&text).unwrap_err());
            assert!(
                said.contains(&format!(
                    "rwv.lock holds {named}, which this rwv does not read"
                )) && said.contains("written by a newer rwv than this one"),
                "{said}"
            );
            assert!(!said.contains("rwv lock`"), "{said}");
        }
    }

    #[test]
    fn a_lock_value_this_rwv_does_not_know_is_refused_as_a_newer_rwvs() {
        let text = r#"{"repositories": {"github/acme/app": {"type": "fossil", "url": "https://github.com/acme/app.git", "version": "0123456789012345678901234567890123456789"}}}"#;
        let said = format!("{:#}", LockFile::from_json_str(text).unwrap_err());
        assert!(
            said.contains(
                "rwv.lock holds a value this rwv does not know: a typo, or written by a newer \
                 rwv than this one"
            ),
            "{said}"
        );
    }

    const MEMBER_APP: &str = "[repositories.\"github/acme/app\"]\ntype = \"git\"\n\
                              url = \"https://github.com/acme/app.git\"\nbranch = \"main\"\n\
                              role = \"owned\"\n";

    #[test]
    fn a_listed_unknown_key_is_read_as_absent_and_an_unlisted_one_still_refuses() {
        let listed = format!(
            "ignore-if-unknown = [\"workweave.scratch-patterns\"]\n{MEMBER_APP}\n\
             [workweave]\nscratch-patterns = [\"*.log\"]\n"
        );
        let m = Manifest::from_toml_str(&listed).unwrap_or_else(|e| panic!("{e:#}"));
        assert_eq!(m.ignored.len(), 1);
        assert_eq!(m.ignored[0].key, "scratch-patterns");
        assert_eq!(m.workweave, Some(WorkweaveConfig::default()));

        let unlisted = listed.replace("ignore-if-unknown = [\"workweave.scratch-patterns\"]\n", "");
        let err = Manifest::from_toml_str(&unlisted).unwrap_err();
        assert!(
            err.downcast_ref::<UnknownManifestKeys>().is_some(),
            "{err:#}"
        );
    }

    #[test]
    fn a_list_written_below_a_table_is_refused_as_the_top_level_key_it_is() {
        let text = format!("{MEMBER_APP}ignore-if-unknown = [\"workweave.x\"]\n");
        let said = format!("{:#}", Manifest::from_toml_str(&text).unwrap_err());
        assert!(
            said.contains(
                "`ignore-if-unknown` in member github/acme/app at line 6, a top-level key"
            ),
            "{said}"
        );
    }

    #[test]
    fn an_unknown_value_names_the_upgrade_and_not_a_file_rwv_will_not_rewrite() {
        let text = "[repositories.\"github/acme/app\"]\ntype = \"git\"\n\
                    url = \"https://github.com/acme/app.git\"\nbranch = \"main\"\n\
                    role = \"shared\"\n";
        let said = format!("{:#}", Manifest::from_toml_str(text).unwrap_err());
        assert!(said.contains("upgrade"), "{said}");
        assert!(!said.contains("will not rewrite"), "{said}");
    }

    #[test]
    fn the_retired_role_spelling_is_not_called_a_newer_rwvs_value() {
        let text = "[repositories.\"github/acme/app\"]\ntype = \"git\"\n\
                    url = \"https://github.com/acme/app.git\"\nbranch = \"main\"\n\
                    role = \"primary\"\n";
        let said = format!("{:#}", Manifest::from_toml_str(text).unwrap_err());
        assert!(!said.contains("newer rwv"), "{said}");
    }

    #[test]
    fn a_listed_known_key_is_read_as_this_release_reads_it() {
        let text = "ignore-if-unknown = [\"workweave.disposable\"]\n[repositories]\n\n\
                    [workweave]\ndisposable = [\"scratch\"]\n";
        let m = Manifest::from_toml_str(text).unwrap_or_else(|e| panic!("{e:#}"));
        assert!(m.ignored.is_empty());
        assert_eq!(m.workweave.unwrap().disposable, vec!["scratch"]);
    }

    #[test]
    fn a_star_stands_for_one_map_key_or_array_element_and_no_more() {
        let text = format!(
            "ignore-if-unknown = [\n    \"repositories.*.mirror\",\n    \
             \"integrations.static-files.files.*.mode\",\n]\n{MEMBER_APP}mirror = \"x\"\n\n\
             [integrations.static-files]\nfiles = [{{ path = \"a.md\", mode = 1 }}]\n"
        );
        let m = Manifest::from_toml_str(&text).unwrap_or_else(|e| panic!("{e:#}"));
        assert_eq!(m.ignored.len(), 2);

        let deeper = text.replace("\"repositories.*.mirror\"", "\"*.mirror\"");
        let err = Manifest::from_toml_str(&deeper).unwrap_err();
        let unknown = err
            .downcast_ref::<UnknownManifestKeys>()
            .unwrap_or_else(|| panic!("{err:#}"));
        assert_eq!(unknown.keys[0].key, "mirror");
    }

    #[test]
    fn a_retired_key_refuses_though_it_is_listed() {
        let text = "ignore-if-unknown = [\"workweave.discard-unrecognized\"]\n[repositories]\n\n\
                    [workweave]\ndiscard-unrecognized = true\n";
        let said = format!("{:#}", Manifest::from_toml_str(text).unwrap_err());
        assert!(said.contains("was retired"), "{said}");
    }

    #[test]
    fn an_entry_that_is_no_key_path_refuses_the_load() {
        for entry in ["", "workweave..link", "workweave.\"link", "a b"] {
            let text = format!("ignore-if-unknown = [{entry:?}]\n[repositories]\n");
            let said = format!("{:#}", Manifest::from_toml_str(&text).unwrap_err());
            assert!(said.contains("is a dotted key path"), "{entry:?}: {said}");
        }
        let quoted = "ignore-if-unknown = ['repositories.\"github/acme/app\".mirror']\n";
        let text = format!("{quoted}{MEMBER_APP}mirror = 1\n");
        Manifest::from_toml_str(&text).unwrap_or_else(|e| panic!("{e:#}"));
    }

    #[test]
    fn a_write_keeps_entries_for_unknown_keys_present_and_drops_the_rest() {
        let text = format!(
            "ignore-if-unknown = [\n    \"workweave.disposable\",\n    \"workweave.gone\",\n    \
             \"workweave.scratch-patterns\",\n]\n{MEMBER_APP}\n[workweave]\n\
             disposable = [\"scratch\"]\nscratch-patterns = [\"*.log\"]\n"
        );
        let (edited, after) = Manifest::edit_text(&text, |m| {
            m.workweave.as_mut().unwrap().link = vec![".env".into()]
        })
        .unwrap();
        assert!(
            edited.starts_with("ignore-if-unknown = [\n    \"workweave.scratch-patterns\",\n]\n"),
            "{edited}"
        );
        assert!(
            edited.contains("scratch-patterns = [\"*.log\"]"),
            "{edited}"
        );
        assert_eq!(after.ignored.len(), 1);

        let stale = format!(
            "ignore-if-unknown = [\"workweave.scratch-patterns\"]\n{MEMBER_APP}\n\
             [workweave]\ndisposable = [\"scratch\"]\n"
        );
        let (unlisted, _) = Manifest::edit_text(&stale, |m| {
            m.workweave.as_mut().unwrap().link = vec![".env".into()]
        })
        .unwrap();
        assert!(!unlisted.contains("ignore-if-unknown"), "{unlisted}");
    }

    #[test]
    fn a_write_lists_each_ignorable_key_present_and_nothing_else() {
        let text = format!("{MEMBER_APP}\n[workweave]\ndisposable = [\"scratch\"]\n");
        let (edited, _) = Manifest::edit_text_listing(
            &text,
            |m| m.workweave.as_mut().unwrap().link = vec![".env".into()],
            &["workweave.disposable", "workweave.copy"],
        )
        .unwrap();
        assert!(
            edited.starts_with("ignore-if-unknown = [\n    \"workweave.disposable\",\n]\n"),
            "{edited}"
        );
        let (unchanged, _) = Manifest::edit_text_listing(
            &text,
            |m| m.workweave.as_mut().unwrap().disposable = vec!["scratch".into()],
            &["workweave.disposable"],
        )
        .unwrap();
        assert_eq!(
            unchanged, text,
            "a write that changes nothing writes no list"
        );
    }

    #[test]
    fn a_change_to_a_listed_key_alone_is_a_change_to_what_the_file_declares() {
        let text = |value: &str| {
            format!(
                "ignore-if-unknown = [\"workweave.scratch-patterns\"]\n{MEMBER_APP}\n\
                 [workweave]\nscratch-patterns = [\"{value}\"]\n"
            )
        };
        let a = Manifest::from_toml_str(&text("*.log")).unwrap();
        let b = Manifest::from_toml_str(&text("*.tmp")).unwrap();
        assert!(!a.declares_same(&b));
        assert!(a.declares_same(&Manifest::from_toml_str(&text("*.log")).unwrap()));
    }

    #[test]
    fn dropping_unknown_keys_leaves_a_listed_one() {
        let text = format!(
            "ignore-if-unknown = [\"workweave.scratch-patterns\"]\n{MEMBER_APP}\n\
             [workweave]\nscratch-patterns = [\"*.log\"]\nlinkk = [\".env\"]\n"
        );
        let (dropped, removed) = drop_unknown_keys(&text).expect("the unlisted key drops");
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].key, "linkk");
        assert!(dropped.contains("scratch-patterns"), "{dropped}");
    }

    #[test]
    fn a_member_renamed_under_an_entry_naming_it_keeps_its_listed_key_listed() {
        let text = format!(
            "ignore-if-unknown = ['repositories.\"github/acme/app\".mirror']\n{MEMBER_APP}mirror = 1\n"
        );
        let (renamed, after) = Manifest::edit_text(&text, |m| {
            assert!(m.rename_repo(
                &RepoPath::new("github/acme/app").unwrap(),
                RepoPath::new("github/acme/zeta").unwrap()
            ));
        })
        .unwrap_or_else(|e| panic!("{e:#}"));
        let held: toml::Table = renamed.parse().unwrap();
        assert_eq!(
            held["repositories"]["github/acme/zeta"]["mirror"].as_integer(),
            Some(1),
            "{renamed}"
        );
        assert_eq!(after.ignored.len(), 1, "{renamed}");
        assert!(
            renamed.contains("repositories.\"github/acme/zeta\".mirror")
                && !renamed.contains("github/acme/app"),
            "{renamed}"
        );
    }

    #[test]
    fn an_older_list_aware_write_keeps_a_newer_rwvs_listed_key_through_emptied_tables() {
        let newer = format!(
            "ignore-if-unknown = [\"workweave.future\"]\n{MEMBER_APP}\n[workweave]\n\
             link = [\".env\"]\nfuture = 1\n"
        );
        let (cleared, _) = Manifest::edit_text(&newer, |m| m.workweave = None).unwrap();
        assert!(
            cleared.contains("future = 1") && cleared.contains("\"workweave.future\""),
            "{cleared}"
        );
        let (removed, _) = Manifest::edit_text(&cleared, |m| {
            m.remove_repo(&RepoPath::new("github/acme/app").unwrap());
        })
        .unwrap();
        assert!(
            removed.contains("future = 1") && removed.contains("\"workweave.future\""),
            "{removed}"
        );
    }

    #[test]
    fn a_listed_key_in_an_integrations_settings_is_read_as_absent_and_kept() {
        let text = format!(
            "ignore-if-unknown = [\"integrations.go-work.future\"]\n{MEMBER_APP}\n\
             [integrations.go-work]\nenabled = true\nfuture = 1\n"
        );
        let m = Manifest::from_toml_str(&text).unwrap_or_else(|e| panic!("{e:#}"));
        assert_eq!(m.ignored.len(), 1);
        let (edited, _) = Manifest::edit_text(&text, |m| {
            m.workweave = Some(WorkweaveConfig {
                link: vec![".env".into()],
                ..Default::default()
            })
        })
        .unwrap();
        assert!(edited.contains("future = 1"), "{edited}");
    }

    #[test]
    fn an_entry_naming_a_known_key_is_reported_and_the_next_write_drops_it() {
        let text = format!(
            "ignore-if-unknown = [\"repositories.*.history\"]\n{MEMBER_APP}history = \"merge\"\n"
        );
        let m = Manifest::from_toml_str(&text).unwrap_or_else(|e| panic!("{e:#}"));
        assert_eq!(
            m.listed_known(),
            [(
                "repositories.*.history".to_owned(),
                "repositories.\"github/acme/app\".history".to_owned()
            )]
        );
        let (edited, after) = Manifest::edit_text(&text, |m| {
            m.workweave = Some(WorkweaveConfig {
                link: vec![".env".into()],
                ..Default::default()
            })
        })
        .unwrap();
        assert!(!edited.contains("ignore-if-unknown"), "{edited}");
        assert!(after.listed_known().is_empty());
    }

    #[test]
    fn removing_a_retired_key_removes_its_entry_too() {
        let text =
            "ignore-if-unknown = [\"workweave.discard-unrecognized\", \"workweave.other\"]\n\
                    [repositories]\n\n[workweave]\ndiscard-unrecognized = true\nother = 1\n";
        let rewritten = rewrite_pre_schema_keys(text).unwrap().unwrap();
        assert!(!rewritten.contains("discard-unrecognized"), "{rewritten}");
        assert!(rewritten.contains("\"workweave.other\""), "{rewritten}");
        Manifest::from_toml_str(&rewritten).unwrap_or_else(|e| panic!("{e:#}"));
    }

    #[test]
    fn removing_a_member_removes_the_keys_listed_in_its_entry() {
        let text =
            format!("ignore-if-unknown = [\"repositories.*.mirror\"]\n{MEMBER_APP}mirror = 1\n");
        let (removed, after) = Manifest::edit_text(&text, |m| {
            m.remove_repo(&RepoPath::new("github/acme/app").unwrap());
        })
        .unwrap_or_else(|e| panic!("{e:#}"));
        assert!(
            !removed.contains("mirror") && !removed.contains("github/acme/app"),
            "{removed}"
        );
        assert!(after.ignored.is_empty());
    }

    #[test]
    fn keeping_anothers_members_keeps_the_keys_listed_in_their_entries() {
        let listed = "ignore-if-unknown = [\"repositories.*.mirror\"]\n";
        for (ours, picked) in [
            ("mirror = 2\n", "mirror = 1\n"),
            ("", "mirror = 1\n"),
            ("mirror = 2\n", ""),
        ] {
            let ours = Manifest::from_toml_str(&format!("{listed}{MEMBER_APP}{ours}")).unwrap();
            let mut picked =
                Manifest::from_toml_str(&format!("{listed}{MEMBER_APP}{picked}")).unwrap();
            assert!(!picked.declares_same(&ours));
            picked.keep_repositories_of(&ours);
            assert!(picked.declares_same(&ours));
        }
    }

    fn nearest_manifest_key(unknown: &str) -> Option<String> {
        let census = std::cell::RefCell::new(census::Census::default());
        let document: toml::Table = "[repositories]".parse().unwrap();
        let walk = census::Walk::new(toml::Value::Table(document), Vec::new(), &census);
        Manifest::deserialize(walk).unwrap();
        let top: Vec<&str> = census.borrow().fields[&Vec::new()].to_vec();
        nearest_key(unknown, &top).map(str::to_owned)
    }

    #[test]
    fn nearest_key_exact_match_returns_itself() {
        assert_eq!(
            nearest_manifest_key("repositories").as_deref(),
            Some("repositories")
        );
        assert_eq!(
            nearest_manifest_key("integrations").as_deref(),
            Some("integrations")
        );
        assert_eq!(
            nearest_manifest_key("workweave").as_deref(),
            Some("workweave")
        );
    }

    #[test]
    fn nearest_key_transposition_counts_as_one_edit() {
        assert_eq!(
            nearest_manifest_key("wrokweave").as_deref(),
            Some("workweave")
        );
    }

    #[test]
    fn nearest_key_one_char_typo() {
        assert_eq!(
            nearest_manifest_key("integrationz").as_deref(),
            Some("integrations")
        );
        assert_eq!(
            nearest_manifest_key("workweve").as_deref(),
            Some("workweave")
        );
    }

    #[test]
    fn nearest_key_completely_unrelated_returns_none() {
        assert_eq!(nearest_manifest_key("xyzzy"), None);
        assert_eq!(nearest_manifest_key("metadata"), None);
    }
}

#[cfg(test)]
mod vcs_type_tests {
    use super::VcsType;
    use std::path::Path;

    #[test]
    fn a_directory_two_backends_open_is_refused_rather_than_given_to_either() {
        let dir = Path::new("/colocated");
        assert_eq!(VcsType::the_one(dir, &[]).unwrap(), None);
        assert_eq!(
            VcsType::the_one(dir, &[VcsType::Git]).unwrap(),
            Some(VcsType::Git)
        );
        let refused = VcsType::the_one(dir, &[VcsType::Git, VcsType::Git]).unwrap_err();
        assert!(
            format!("{refused:#}").contains("nothing declares"),
            "{refused:#}"
        );
    }
}
