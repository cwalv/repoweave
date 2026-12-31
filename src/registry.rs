//! Registry: maps remote hosts/paths to short local prefixes.
//!
//! A registry resolves a repo URL to a local path prefix. The set of
//! registries is fixed at build time, not user-configurable.
//!
//! The `Registry` trait allows different hosts (GitHub, GitLab, self-hosted)
//! to have different URL parsing, authentication, and discovery behavior.

use crate::manifest::{RepoPath, RepoUrl, VcsType};
use crate::path_spelling::{file_url_suggestion, is_absolute_spelling, mint_file_url};
use crate::refusal::RefusalKind;
use crate::vcs::{RemoteHandle, Vcs, VcsError};
use std::borrow::Cow;
use std::path::{Path, PathBuf};

/// A short name for a code host or directory that serves as the first path
/// segment in the canonical layout: `{registry}/{owner}/{repo}/`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct RegistryName(String);

impl RegistryName {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for RegistryName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Parsed identity of a repo within a registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoId {
    owner: String,
    repo: String,
}

impl RepoId {
    pub fn new(owner: impl Into<String>, repo: impl Into<String>) -> Self {
        Self {
            owner: owner.into(),
            repo: repo.into(),
        }
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn repo(&self) -> &str {
        &self.repo
    }
}

/// The canonical local-path shape every mint site shares:
/// `{registry}/{owner}/{repo}`.
///
/// A `String` and not a `PathBuf` because this value is an identity — the
/// manifest key `RepoPath` validates, whose separators are `/` by contract —
/// and `PathBuf::join` renders with the platform separator, which on Windows
/// mints a spelling the validator refuses.
pub(crate) fn canonical_local_path(registry: &str, owner: &str, repo: &str) -> String {
    format!("{registry}/{owner}/{repo}")
}

/// Why [`placement_result`] could not place `source`.
pub(crate) enum PlacementError {
    /// No built-in registry or host mapping applies to `source` at all —
    /// there is nothing here to derive a path from.
    NoMatch,
    /// A path was derived, but [`RepoPath::new`]'s own validation rejects it.
    Invalid(crate::manifest::RepoPathError),
}

/// [`placement`], keeping the reason for a failure a caller needs to render
/// a specific refusal from — a validation failure on a derived path is a
/// different condition from there being no registry to derive one at all,
/// and the two route to different operator-facing messages.
pub(crate) fn placement_result(source: &RepoUrl) -> Result<RepoPath, PlacementError> {
    let raw = source.to_string();
    let path = source
        .local_path()
        .or_else(|| derive_local_path_from_url(&raw))
        .ok_or(PlacementError::NoMatch)?;
    RepoPath::new(path).map_err(PlacementError::Invalid)
}

/// The canonical local path `source` belongs at, or `None` when it names
/// neither a URL a built-in registry resolves nor a registry-qualified
/// shorthand.
///
/// The only site in this crate that turns a clone source's identity into a
/// path; every other `RepoPath` construction is a lookup key against
/// something that already exists or an observation of where a checkout
/// already sits.
pub fn placement(source: &RepoUrl) -> Option<RepoPath> {
    placement_result(source).ok()
}

/// Derive a local path for a URL no built-in registry matched, in the same
/// `{registry}/{owner}/{repo}` shape a matched registry would have produced.
/// The registry segment is the URL's own host (user-info and port stripped),
/// or `local` for `file://`, which has none. The bare `{owner}/{repo}` shape
/// a matched registry never produces is not a valid substitute here: it
/// collides with the workspace-root layout every other repo is written
/// under.
fn derive_local_path_from_url(url: &str) -> Option<String> {
    let (registry, path_str) = if let Some(rest) = url.strip_prefix("file://") {
        ("local".to_owned(), rest)
    } else if url.contains("://") {
        let rest = url.split("://").nth(1)?;
        let (authority, path) = rest.split_once('/')?;
        let host = authority.rsplit('@').next()?.split(':').next()?;
        if host.is_empty() {
            return None;
        }
        (host.to_owned(), path)
    } else {
        return None;
    };

    let trimmed = path_str.trim_end_matches('/');
    let segments: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    if segments.len() < 2 {
        return None;
    }

    let repo = segments[segments.len() - 1];
    let owner = segments[segments.len() - 2];
    let repo = repo.strip_suffix(".git").unwrap_or(repo);

    if owner.is_empty() || repo.is_empty() {
        return None;
    }

    Some(canonical_local_path(&registry, owner, repo))
}

/// One parameter a registry's [`Registry::plan_creation`] needs.
///
/// Rendered, not written twice: the missing-parameter refusal and the
/// generated `rwv explain add` creation-parameter table both walk
/// [`Registry::creation_params`], so a registry that grows a parameter grows
/// both surfaces from the same slice.
#[derive(Debug, Clone, Copy)]
pub struct ParamSpec {
    pub name: &'static str,
    pub required: bool,
    pub kind: ParamKind,
    pub help: &'static str,
}

/// How the verb reads a parameter's value before
/// [`Registry::plan_creation`] sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamKind {
    Text,
    /// A filesystem path. A relative spelling resolves against the directory
    /// rwv was invoked from, so `plan_creation` only ever sees an absolute one.
    Path,
}

/// The parsed `--param`/`--params-json` values a creation address carries,
/// merged with whatever the address's own shorthand supplied.
///
/// String-valued only: a [`ParamKind`] says how a value is read, not what
/// it holds, so a caller parsing `--params-json` rejects a non-string value
/// before it would reach here rather than stringifying it silently.
#[derive(Debug, Clone, Default)]
pub struct ParamMap(std::collections::BTreeMap<String, String>);

impl ParamMap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert `name=value`, returning the previous value if `name` was
    /// already present — the signal a caller merging several sources (an
    /// address's own shorthand, `--param`, `--params-json`) uses to detect a
    /// key supplied more than once.
    pub fn insert(&mut self, name: impl Into<String>, value: impl Into<String>) -> Option<String> {
        self.0.insert(name.into(), value.into())
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }
}

/// Why [`Registry::plan_creation`] refused `params`.
#[derive(Debug, Clone)]
pub enum CreationParamError {
    /// A required [`ParamSpec::name`] has no entry in the map.
    Missing(Vec<&'static str>),
    /// The map carries a name this registry's [`Registry::creation_params`]
    /// does not declare.
    Unrecognized(String),
    /// The named parameter must be an absolute path and is not.
    NotAbsolute(&'static str),
}

/// What must exist upstream of a member this design creates, before the
/// member itself is cloned or initialized from it.
#[derive(Debug, Clone)]
pub enum Upstream {
    /// rwv creates it, here, before the member is cloned from it.
    InitBareAt(PathBuf),
    /// The URL names a repo rwv cannot bring into existence.
    Named,
}

/// What a registry's [`Registry::plan_creation`] hands back: the URL the new
/// member will be known by, the backend that creates it, and what — if
/// anything — rwv must bring into existence upstream first.
#[derive(Debug, Clone)]
pub struct CreationPlan {
    pub url: CloneUrl,
    pub vcs: VcsType,
    pub upstream: Upstream,
}

/// `params` declares every name in `specs` and nothing outside it.
///
/// Shared by every [`Registry::plan_creation`] implementation so "a required
/// parameter is missing" and "an unrecognized one was supplied" are checked
/// identically everywhere, rather than each registry re-deriving the same
/// two loops.
fn check_creation_params(specs: &[ParamSpec], params: &ParamMap) -> Result<(), CreationParamError> {
    let declared: std::collections::HashSet<&str> = specs.iter().map(|s| s.name).collect();
    for key in params.keys() {
        if !declared.contains(key) {
            return Err(CreationParamError::Unrecognized(key.to_owned()));
        }
    }
    let missing: Vec<&'static str> = specs
        .iter()
        .filter(|s| s.required && params.get(s.name).is_none())
        .map(|s| s.name)
        .collect();
    if !missing.is_empty() {
        return Err(CreationParamError::Missing(missing));
    }
    Ok(())
}

/// A code host or directory that can resolve URLs to local paths.
///
/// Different registries may parse URLs differently (HTTPS vs SSH vs
/// custom schemes), support different auth mechanisms, or offer API-based
/// repo discovery. The trait captures the common operations repoweave needs.
pub trait Registry {
    /// Short name used as the first path segment (e.g., `"github"`).
    fn name(&self) -> &RegistryName;

    /// If `raw` belongs to this registry, return the parsed [`RepoUrl`] variant.
    ///
    /// Each registry publishes the patterns it recognizes; `RepoUrl::from_str`
    /// walks the registry list and returns the first match. Implementations
    /// return `None` for inputs they don't recognize.
    fn matches(&self, raw: &str) -> Option<RepoUrl>;

    /// Construct a clone URL from an owner/repo pair.
    ///
    /// `None` from a registry that cannot name a repo by owner and repo
    /// alone, as a directory-based one cannot.
    fn clone_url(&self, id: &RepoId) -> Option<CloneUrl>;

    /// The parameters `plan_creation` needs to create a repo through this
    /// registry.
    fn creation_params(&self) -> &[ParamSpec];

    /// Turn a filled-in parameter map into a plan for creating a repo.
    fn plan_creation(&self, params: &ParamMap) -> Result<CreationPlan, CreationParamError>;
}

// ---------------------------------------------------------------------------
// Domain-based registry (GitHub, GitLab, Bitbucket, self-hosted)
// ---------------------------------------------------------------------------

/// A registry that matches URLs by domain name.
/// Handles `https://{domain}/owner/repo.git` and `git@{domain}:owner/repo.git`.
pub struct DomainRegistry {
    pub registry_name: RegistryName,
    pub domain: String,
}

impl Registry for DomainRegistry {
    fn name(&self) -> &RegistryName {
        &self.registry_name
    }

    fn matches(&self, raw: &str) -> Option<RepoUrl> {
        // HTTPS: https://{domain}/owner/repo[.git]
        if let Some(path) = raw
            .strip_prefix("https://")
            .and_then(|r| r.strip_prefix(self.domain.as_str()))
            .and_then(|r| r.strip_prefix('/'))
        {
            if let Some((owner, repo)) = extract_owner_repo(path) {
                return Some(RepoUrl::Https {
                    registry: self.registry_name.clone(),
                    host: self.domain.clone(),
                    owner,
                    repo,
                });
            }
        }
        // SSH: git@{domain}:owner/repo[.git]
        if let Some(path) = raw
            .strip_prefix("git@")
            .and_then(|r| r.strip_prefix(self.domain.as_str()))
            .and_then(|r| r.strip_prefix(':'))
        {
            if let Some((owner, repo)) = extract_owner_repo(path) {
                return Some(RepoUrl::Ssh {
                    registry: self.registry_name.clone(),
                    host: self.domain.clone(),
                    owner,
                    repo,
                });
            }
        }
        // 3-part shorthand: {registry_name}/owner/repo
        let parts: Vec<&str> = raw.split('/').collect();
        if parts.len() == 3
            && parts[0] == self.registry_name.as_str()
            && !parts[1].is_empty()
            && !parts[2].is_empty()
        {
            return Some(RepoUrl::Shorthand {
                registry: self.registry_name.clone(),
                owner: parts[1].to_owned(),
                repo: parts[2].to_owned(),
            });
        }
        None
    }

    fn clone_url(&self, id: &RepoId) -> Option<CloneUrl> {
        Some(CloneUrl(
            RepoUrl::Https {
                registry: self.registry_name.clone(),
                host: self.domain.clone(),
                owner: id.owner().to_owned(),
                repo: id.repo().to_owned(),
            }
            .to_string(),
        ))
    }

    fn creation_params(&self) -> &[ParamSpec] {
        DOMAIN_CREATION_PARAMS
    }

    fn plan_creation(&self, params: &ParamMap) -> Result<CreationPlan, CreationParamError> {
        check_creation_params(DOMAIN_CREATION_PARAMS, params)?;
        let owner = params.get("owner").expect("checked required above");
        let repo = params.get("repo").expect("checked required above");
        let url = self
            .clone_url(&RepoId::new(owner, repo))
            .expect("DomainRegistry::clone_url always returns Some");
        Ok(CreationPlan {
            url,
            vcs: VcsType::Git,
            upstream: Upstream::Named,
        })
    }
}

const DOMAIN_CREATION_PARAMS: &[ParamSpec] = &[
    ParamSpec {
        name: "owner",
        required: true,
        kind: ParamKind::Text,
        help: "the account or organization that owns the repo",
    },
    ParamSpec {
        name: "repo",
        required: true,
        kind: ParamKind::Text,
        help: "the repo's name",
    },
];

/// The repo's own name at the tail of a clone source.
///
/// The last path segment with a `.git` suffix removed, reading past a
/// `git@host:owner/repo` colon as a separator the way git does. Sources that
/// no registry matched still have a nameable tail, which is what makes this
/// the fallback `rwv clone` and `CloneInfo` extraction reach for.
pub fn repo_name_from_source(source: &str) -> String {
    let trimmed = source.trim_end_matches('/');
    let last_segment = trimmed.rsplit('/').next().unwrap_or(trimmed);
    let last_segment = last_segment.rsplit(':').next().unwrap_or(last_segment);
    last_segment
        .strip_suffix(".git")
        .unwrap_or(last_segment)
        .to_string()
}

/// Extract `owner/repo` from the path portion of a URL. Strips a single
/// trailing `.git` suffix and ignores any segments past the first two.
fn extract_owner_repo(path: &str) -> Option<(String, String)> {
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut parts = path.split('/').filter(|s| !s.is_empty());
    let owner = parts.next()?;
    let repo = parts.next()?;
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some((owner.to_owned(), repo.to_owned()))
}

// ---------------------------------------------------------------------------
// Built-in registries and CloneInfo extraction
// ---------------------------------------------------------------------------

/// A remote in the spelling git takes it: never registry shorthand, never a
/// plain path. An absolute path is held as its `file://` URL.
#[derive(Debug, Clone)]
pub struct CloneUrl(String);

impl CloneUrl {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether `self` and `other` spell one remote: a trailing `/` or `.git`,
    /// `git@host:` for `https://host/`, percent-encoding in a `file://` URL,
    /// and ASCII case do not tell two remotes apart. A `file://` URL keeps its
    /// `//`, so a UNC share never matches an `https://` host of the same name.
    /// Not a security-grade comparison.
    pub fn names_same_remote(&self, other: &CloneUrl) -> bool {
        self.remote_key() == other.remote_key()
    }

    /// `why` a command that was given the url failed, without its secret part.
    pub(crate) fn unsaid_in(&self, why: anyhow::Error) -> anyhow::Error {
        let shown = without_secret(&self.0);
        if shown == self.0 {
            return why;
        }
        let said = format!("{why:#}").replace(&self.0, &shown);
        let hidden = shown
            .split_once("***")
            .and_then(|(before, after)| self.0.strip_prefix(before)?.strip_suffix(after));
        let hidden = hidden.unwrap_or(&self.0);
        let user = hidden.split(':').next().unwrap_or(hidden);
        let said = said.replace(hidden, "***");
        let said = said.replace(&format!("//{user}@"), "//***@");
        crate::untokened!(EnvironmentPassthrough, "{said}")
    }

    fn remote_key(&self) -> String {
        let s = self.0.trim().trim_end_matches('/');
        let body = if let Some(rest) = s.strip_prefix("git@") {
            rest.replacen(':', "/", 1)
        } else if let Some(rest) = s.strip_prefix("https://") {
            rest.to_owned()
        } else if let Some(rest) = s.strip_prefix("http://") {
            rest.to_owned()
        } else if let Some(rest) = s.strip_prefix("ssh://") {
            rest.trim_start_matches("git@").to_owned()
        } else if let Some(rest) = s.strip_prefix("file:") {
            percent_decode(rest)
        } else {
            s.to_owned()
        };
        body.trim_end_matches('/')
            .trim_end_matches(".git")
            .to_ascii_lowercase()
    }
}

/// `url` with `***` for the part that may be a secret: the password of an ssh
/// address, and all that stands before the `@` of any other.
pub(crate) fn without_secret(url: &str) -> Cow<'_, str> {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.into();
    };
    let host = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let Some((user, _)) = host.rsplit_once('@') else {
        return url.into();
    };
    let rest = &rest[user.len()..];
    match (scheme.contains("ssh"), user.split_once(':')) {
        (true, None) => url.into(),
        (true, Some((name, _))) => format!("{scheme}://{name}:***{rest}").into(),
        (false, _) => format!("{scheme}://***{rest}").into(),
    }
}

pub(crate) fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let decoded = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match decoded {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What a clone records as its remote, as configured rather than as an
/// `insteadOf` rule rewrites it.
#[derive(Debug, Clone)]
pub enum RecordedRemote {
    Url(CloneUrl),
    /// git reads a relative path from the top of whichever checkout it runs
    /// in, and every checkout of a member shares the one record, so the path
    /// names a different remote from each checkout.
    RelativePath(String),
}

impl RecordedRemote {
    pub(crate) fn read(text: String) -> RecordedRemote {
        if is_absolute_spelling(&text) {
            RecordedRemote::Url(CloneUrl(mint_file_url(&text)))
        } else if names_a_local_path(&text) {
            RecordedRemote::RelativePath(text)
        } else {
            RecordedRemote::Url(CloneUrl(text))
        }
    }
}

impl std::fmt::Display for RecordedRemote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RecordedRemote::Url(url) => url.fmt(f),
            RecordedRemote::RelativePath(path) => f.write_str(path),
        }
    }
}

/// git's reading of a remote with no `://`: a local path unless a `:` comes
/// before any `/`, which makes it SCP-style `host:path`.
pub(crate) fn names_a_local_path(text: &str) -> bool {
    if text.contains("://") {
        return false;
    }
    match (text.find(':'), text.find('/')) {
        (None, _) => true,
        (Some(colon), Some(slash)) => slash < colon,
        (Some(_), None) => false,
    }
}

/// Every remote `repo` records, each with the url it records.
pub fn recorded_remotes(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
) -> Result<Vec<(RemoteHandle, RecordedRemote)>, VcsError> {
    Ok(views
        .store(vcs, repo)
        .map(|view| view.recorded_urls())?
        .into_iter()
        .map(|r| (r.remote, RecordedRemote::read(r.url)))
        .collect())
}

impl std::fmt::Display for CloneUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&CloneUrl> for RepoUrl {
    fn from(url: &CloneUrl) -> Self {
        url.as_str()
            .parse()
            .expect("RepoUrl::from_str is infallible")
    }
}

/// Result of resolving a source (URL or shorthand) to a real clone URL.
#[derive(Debug, Clone)]
pub struct CloneInfo {
    pub url: CloneUrl,
    pub registry: RegistryName,
    pub id: RepoId,
}

/// Extract a [`CloneInfo`] from a parsed [`RepoUrl`].
///
/// HTTPS and SSH variants pass through directly — their registry, owner,
/// and repo are already known from parsing. Shorthand variants are converted
/// into a real clone URL via the registry they name. Unknown variants
/// that look like URLs are accepted with a synthetic `"unknown"` registry;
/// non-URL Unknowns error.
pub fn resolve_to_clone_info(source: &RepoUrl) -> anyhow::Result<CloneInfo> {
    match source {
        RepoUrl::Https {
            registry,
            owner,
            repo,
            ..
        }
        | RepoUrl::Ssh {
            registry,
            owner,
            repo,
            ..
        } => Ok(CloneInfo {
            url: CloneUrl(source.to_string()),
            registry: registry.clone(),
            id: RepoId::new(owner.as_str(), repo.as_str()),
        }),
        RepoUrl::Shorthand {
            registry,
            owner,
            repo,
        } => {
            let registries = builtin_registries();
            let reg = registries
                .iter()
                .find(|r| r.name() == registry)
                .expect("Shorthand registry names only ever come from a builtin registry");
            let id = RepoId::new(owner.as_str(), repo.as_str());
            let url = reg
                .clone_url(&id)
                .expect("the only Registry impl always supports clone URLs");
            Ok(CloneInfo {
                url,
                registry: registry.clone(),
                id,
            })
        }
        RepoUrl::Unknown(s) => {
            if source.is_url() {
                let project_name = repo_name_from_source(s);
                Ok(CloneInfo {
                    url: CloneUrl(s.clone()),
                    registry: RegistryName::new("unknown"),
                    id: RepoId::new("", project_name),
                })
            } else {
                Err(unresolvable_source(None, s, None))
            }
        }
    }
}

/// The refusal for a source that is neither a URL nor a registry shorthand,
/// naming both spellings it could have meant: a shorthand, whose first segment
/// names the registry, and a `file://` URL for a local path, spelled as the
/// command `verb` would take it. `other` is the verb's own further reading of
/// a path, when it has one.
pub(crate) fn unresolvable_source(
    verb: Option<&str>,
    source: &str,
    other: Option<String>,
) -> anyhow::Error {
    let shorthand_registries: Vec<String> = builtin_registries()
        .iter()
        .filter(|r| r.matches(&format!("{}/o/r", r.name().as_str())).is_some())
        .map(|r| r.name().as_str().to_owned())
        .collect();
    let file_url = file_url_suggestion(source);
    let (lead, spelled) = match verb {
        Some(verb) => (verb.to_owned(), format!("{verb} {file_url}")),
        None => ("cannot resolve".to_owned(), file_url),
    };
    let mut message = format!(
        "{lead}: '{source}' is neither a URL nor a registry shorthand. A shorthand names its \
         registry first, `<registry>/<owner>/<repo>`, where <registry> is one of {}. A local \
         path is spelled as a URL: `{spelled}`.",
        shorthand_registries.join(", "),
    );
    if let Some(other) = other {
        message.push(' ');
        message.push_str(&other);
    }
    crate::refusal::refusal(RefusalKind::UnresolvableRepoSource, message)
}

/// The short names of the built-in registries — the first path segment of
/// the canonical layout, and the directory names a weave root carries.
pub fn builtin_registry_names() -> Vec<RegistryName> {
    builtin_registries()
        .iter()
        .map(|r| r.name().clone())
        .collect()
}

/// Split a canonical local path into `(registry, owner, repo)`.
///
/// The inverse of [`canonical_local_path`]. Returns `None` unless all three
/// segments are present and non-empty; anything past the third stays with
/// `repo`.
pub(crate) fn split_canonical_local_path(path: &str) -> Option<(&str, &str, &str)> {
    let mut parts = path.splitn(3, '/');
    let registry = parts.next()?;
    let owner = parts.next()?;
    let repo = parts.next()?;
    if registry.is_empty() || owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some((registry, owner, repo))
}

/// Built-in registries for well-known hosts.
pub fn builtin_registries() -> Vec<Box<dyn Registry>> {
    vec![
        Box::new(DomainRegistry {
            registry_name: RegistryName::new("github"),
            domain: "github.com".into(),
        }),
        Box::new(DomainRegistry {
            registry_name: RegistryName::new("gitlab"),
            domain: "gitlab.com".into(),
        }),
        Box::new(DomainRegistry {
            registry_name: RegistryName::new("bitbucket"),
            domain: "bitbucket.org".into(),
        }),
        // `matches` claims nothing, so `RepoUrl::from_str` can never mint
        // `Shorthand { registry: local }` — `local` is reachable only by
        // being named as a creation address.
        Box::new(LocalRegistry {
            registry_name: RegistryName::new("local"),
        }),
    ]
}

// ---------------------------------------------------------------------------
// Local registry — a directory rwv creates and clones from, not a host
// ---------------------------------------------------------------------------

/// A registry with no host: creating through it means creating a bare
/// upstream under an operator-supplied directory and cloning the member from
/// that. It never matches an existing source and never mints a clone URL for
/// one — both would require inferring a directory from the outside, which
/// isn't given, and `matches` claiming even one input would let a `local`
/// shorthand mint from `DomainRegistry`'s parse path, breaking the
/// `resolve_to_clone_info` default this list's append order relies on.
pub struct LocalRegistry {
    pub registry_name: RegistryName,
}

const LOCAL_CREATION_PARAMS: &[ParamSpec] = &[
    ParamSpec {
        name: "root",
        required: true,
        kind: ParamKind::Path,
        help:
            "the directory the repository is created under, absolute or relative to where rwv runs",
    },
    ParamSpec {
        name: "owner",
        required: true,
        kind: ParamKind::Text,
        help: "the owner segment of the placement path",
    },
    ParamSpec {
        name: "repo",
        required: true,
        kind: ParamKind::Text,
        help: "the repo segment of the placement path",
    },
];

impl Registry for LocalRegistry {
    fn name(&self) -> &RegistryName {
        &self.registry_name
    }

    fn matches(&self, _raw: &str) -> Option<RepoUrl> {
        None
    }

    fn clone_url(&self, _id: &RepoId) -> Option<CloneUrl> {
        None
    }

    fn creation_params(&self) -> &[ParamSpec] {
        LOCAL_CREATION_PARAMS
    }

    fn plan_creation(&self, params: &ParamMap) -> Result<CreationPlan, CreationParamError> {
        check_creation_params(LOCAL_CREATION_PARAMS, params)?;
        let root = params.get("root").expect("checked required above");
        let owner = params.get("owner").expect("checked required above");
        let repo = params.get("repo").expect("checked required above");
        // The upstream directory is named exactly as the URL spells it — no
        // `.git` suffix — so the URL and the path are the same string and
        // the mapping needs no rule.
        if !is_absolute_spelling(root) {
            return Err(CreationParamError::NotAbsolute("root"));
        }
        let url = CloneUrl(mint_file_url(&format!("{root}/{owner}/{repo}")));
        let bare_path = PathBuf::from(root).join(owner).join(repo);
        Ok(CreationPlan {
            url,
            vcs: VcsType::Git,
            upstream: Upstream::InitBareAt(bare_path),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn github_reg() -> DomainRegistry {
        DomainRegistry {
            registry_name: RegistryName::new("github"),
            domain: "github.com".into(),
        }
    }

    fn gitlab_reg() -> DomainRegistry {
        DomainRegistry {
            registry_name: RegistryName::new("gitlab"),
            domain: "gitlab.com".into(),
        }
    }

    // -----------------------------------------------------------------------
    // DomainRegistry::matches edge cases
    // -----------------------------------------------------------------------

    #[test]
    fn an_address_is_shown_without_what_is_secret_in_it() {
        for (url, shown) in [
            ("https://me:pw@host/a/b.git", "https://***@host/a/b.git"),
            ("https://token@host/a", "https://***@host/a"),
            ("https://me:p@w@host/a", "https://***@host/a"),
            ("ssh://me:pw@host/a", "ssh://me:***@host/a"),
            ("ssh://git@host/a", "ssh://git@host/a"),
            ("git@host:a/b.git", "git@host:a/b.git"),
            ("https://host/a@b", "https://host/a@b"),
            ("https://host?x=a@b", "https://host?x=a@b"),
            ("a/b", "a/b"),
        ] {
            assert_eq!(without_secret(url), shown, "{url}");
        }
    }

    #[test]
    fn what_git_says_of_an_address_is_told_without_its_secret() {
        let url: RepoUrl = "https://me:pw@host/a/b.git".parse().unwrap();
        let url = resolve_to_clone_info(&url).unwrap().url;
        for (said, told) in [
            (
                "no 'https://me:pw@host/a/b.git/'",
                "no 'https://***@host/a/b.git/'",
            ),
            (
                "no password for 'https://me@host'",
                "no password for 'https://***@host'",
            ),
            ("no me at all", "no me at all"),
        ] {
            let why = url.unsaid_in(anyhow::anyhow!("{said}"));
            assert_eq!(why.to_string(), told);
        }
    }

    #[test]
    fn domain_matches_https_trailing_slash() {
        // Trailing slash is ignored; repo = "repo"
        let url = github_reg()
            .matches("https://github.com/owner/repo/")
            .unwrap();
        assert_eq!(url.owner_repo(), Some(("owner", "repo")));
    }

    #[test]
    fn domain_matches_https_extra_path_segments() {
        // Extra segments beyond owner/repo are discarded
        let url = github_reg()
            .matches("https://github.com/owner/repo/tree/main")
            .unwrap();
        assert_eq!(url.owner_repo(), Some(("owner", "repo")));
    }

    #[test]
    fn domain_matches_ssh_extra_path_segments() {
        let url = github_reg()
            .matches("git@github.com:owner/repo/tree/main")
            .unwrap();
        assert_eq!(url.owner_repo(), Some(("owner", "repo")));
    }

    #[test]
    fn domain_matches_https_only_owner_no_repo() {
        assert!(github_reg().matches("https://github.com/owner").is_none());
    }

    #[test]
    fn domain_matches_ssh_only_owner() {
        assert!(github_reg().matches("git@github.com:owner").is_none());
    }

    #[test]
    fn domain_matches_rejects_domain_prefix_lookalike() {
        // Ensure "github.com.evil.com" doesn't match "github.com"
        assert!(github_reg()
            .matches("https://github.com.evil.com/owner/repo")
            .is_none());
    }

    #[test]
    fn domain_matches_strips_git_suffix_once() {
        let url = github_reg()
            .matches("https://github.com/owner/repo.git")
            .unwrap();
        let (_, repo) = url.owner_repo().unwrap();
        assert_eq!(repo, "repo");
    }

    #[test]
    fn domain_matches_git_in_repo_name() {
        let url = github_reg()
            .matches("https://github.com/owner/my.git.repo.git")
            .unwrap();
        let (_, repo) = url.owner_repo().unwrap();
        assert_eq!(repo, "my.git.repo");
    }

    #[test]
    fn domain_matches_three_part_shorthand_for_self() {
        let url = github_reg().matches("github/owner/repo").unwrap();
        match url {
            RepoUrl::Shorthand {
                registry: r,
                owner,
                repo,
            } => {
                assert_eq!(r.as_str(), "github");
                assert_eq!(owner, "owner");
                assert_eq!(repo, "repo");
            }
            _ => panic!("expected Shorthand variant"),
        }
    }

    #[test]
    fn domain_matches_three_part_shorthand_for_other_returns_none() {
        // gitlab registry doesn't match a 3-part shorthand starting with "github"
        assert!(gitlab_reg().matches("github/owner/repo").is_none());
    }

    // -----------------------------------------------------------------------
    // repo_name_from_source
    // -----------------------------------------------------------------------

    #[test]
    fn repo_name_from_https_url() {
        assert_eq!(
            repo_name_from_source("https://github.com/org/myproject.git"),
            "myproject"
        );
    }

    #[test]
    fn repo_name_from_https_url_no_git_suffix() {
        assert_eq!(
            repo_name_from_source("https://github.com/org/myproject"),
            "myproject"
        );
    }

    #[test]
    fn repo_name_from_file_url() {
        assert_eq!(
            repo_name_from_source("file:///srv/git/project.git"),
            "project"
        );
    }

    #[test]
    fn repo_name_from_file_url_trailing_slash() {
        assert_eq!(
            repo_name_from_source("file:///srv/git/project.git/"),
            "project"
        );
    }

    #[test]
    fn repo_name_from_ssh_url() {
        assert_eq!(repo_name_from_source("git@github.com:org/repo.git"), "repo");
    }

    #[test]
    fn repo_name_from_plain_name() {
        assert_eq!(repo_name_from_source("my-project"), "my-project");
    }

    // -----------------------------------------------------------------------
    // clone_url generation
    // -----------------------------------------------------------------------

    #[test]
    fn clone_url_domain_registry() {
        let id = RepoId::new("alice", "widgets");
        assert_eq!(
            github_reg().clone_url(&id).unwrap().to_string(),
            "https://github.com/alice/widgets.git"
        );
    }

    #[test]
    fn clone_url_domain_registry_gitlab() {
        let id = RepoId::new("org", "project");
        assert_eq!(
            gitlab_reg().clone_url(&id).unwrap().to_string(),
            "https://gitlab.com/org/project.git"
        );
    }

    // -----------------------------------------------------------------------
    // RepoUrl::from_str — registry walking
    // -----------------------------------------------------------------------

    #[test]
    fn from_str_https_matches_first_registry() {
        let url: RepoUrl = "https://github.com/owner/repo.git".parse().unwrap();
        assert_eq!(url.registry(), Some(&RegistryName::new("github")));
        assert_eq!(url.owner_repo(), Some(("owner", "repo")));
        assert_eq!(url.local_path().unwrap(), "github/owner/repo");
    }

    #[test]
    fn from_str_https_matches_second_registry() {
        let url: RepoUrl = "https://gitlab.com/org/proj".parse().unwrap();
        assert_eq!(url.registry(), Some(&RegistryName::new("gitlab")));
        assert_eq!(url.owner_repo(), Some(("org", "proj")));
    }

    #[test]
    fn from_str_unmatched_url_falls_through_to_unknown() {
        let url: RepoUrl = "https://example.com/owner/repo".parse().unwrap();
        assert!(matches!(url, RepoUrl::Unknown(_)));
        assert!(url.is_url());
    }

    #[test]
    fn from_str_ssh_returns_correct_local_path() {
        let url: RepoUrl = "git@github.com:cwalv/repoweave.git".parse().unwrap();
        assert_eq!(url.local_path().unwrap(), "github/cwalv/repoweave");
    }

    #[test]
    fn from_str_two_segments_are_no_shorthand() {
        let url: RepoUrl = "cwalv/repoweave".parse().unwrap();
        assert!(url.is_plain_path(), "{url:?}");
        let refused = resolve_to_clone_info(&url).unwrap_err();
        assert_eq!(
            crate::refusal::kind_of(&refused),
            Some(RefusalKind::UnresolvableRepoSource)
        );
    }

    #[test]
    fn from_str_three_part_shorthand_named_registry() {
        let url: RepoUrl = "gitlab/org/proj".parse().unwrap();
        assert_eq!(url.registry(), Some(&RegistryName::new("gitlab")));
        assert_eq!(url.owner_repo(), Some(("org", "proj")));
        assert_eq!(url.local_path().unwrap(), "gitlab/org/proj");
    }

    #[test]
    fn from_str_three_part_bitbucket() {
        let url: RepoUrl = "bitbucket/team/repo".parse().unwrap();
        assert_eq!(url.registry(), Some(&RegistryName::new("bitbucket")));
        assert_eq!(url.owner_repo(), Some(("team", "repo")));
    }

    #[test]
    fn from_str_three_part_unknown_registry_falls_through() {
        // No registry named "unknown" is in builtin, so this becomes Unknown.
        let url: RepoUrl = "unknown/owner/repo".parse().unwrap();
        assert!(matches!(url, RepoUrl::Unknown(_)));
    }

    #[test]
    fn from_str_single_part_falls_through_to_unknown() {
        let url: RepoUrl = "repo".parse().unwrap();
        assert!(matches!(url, RepoUrl::Unknown(_)));
    }

    #[test]
    fn from_str_four_parts_falls_through_to_unknown() {
        let url: RepoUrl = "a/b/c/d".parse().unwrap();
        assert!(matches!(url, RepoUrl::Unknown(_)));
    }

    #[test]
    fn from_str_empty_string_falls_through_to_unknown() {
        let url: RepoUrl = "".parse().unwrap();
        assert!(matches!(url, RepoUrl::Unknown(_)));
    }

    #[test]
    fn from_str_empty_segments_two_part() {
        let url: RepoUrl = "/repo".parse().unwrap();
        assert!(matches!(url, RepoUrl::Unknown(_)));
        let url: RepoUrl = "owner/".parse().unwrap();
        assert!(matches!(url, RepoUrl::Unknown(_)));
    }

    #[test]
    fn from_str_empty_segments_three_part() {
        let url: RepoUrl = "github//repo".parse().unwrap();
        assert!(matches!(url, RepoUrl::Unknown(_)));
        let url: RepoUrl = "github/owner/".parse().unwrap();
        assert!(matches!(url, RepoUrl::Unknown(_)));
        let url: RepoUrl = "/owner/repo".parse().unwrap();
        // Parses as 3-part with empty first segment via builtin (no registry has empty name)
        // → falls through to Unknown.
        assert!(matches!(url, RepoUrl::Unknown(_)));
    }

    // -----------------------------------------------------------------------
    // RepoUrl::is_url
    // -----------------------------------------------------------------------

    #[test]
    fn is_url_excludes_shorthand() {
        let u: RepoUrl = "https://example.com/repo".parse().unwrap();
        assert!(u.is_url()); // Unknown but URL-shaped
        let u: RepoUrl = "git@github.com:owner/repo.git".parse().unwrap();
        assert!(u.is_url()); // SSH variant
        let u: RepoUrl = "github/owner/repo".parse().unwrap();
        assert!(!u.is_url()); // Shorthand with named registry
    }

    // -----------------------------------------------------------------------
    // resolve_to_clone_info
    // -----------------------------------------------------------------------

    fn parse(s: &str) -> RepoUrl {
        s.parse().unwrap()
    }

    #[test]
    fn resolve_to_clone_info_url_known_registry() {
        let info = resolve_to_clone_info(&parse("https://github.com/org/repo.git")).unwrap();
        assert_eq!(info.url.to_string(), "https://github.com/org/repo.git");
        assert_eq!(info.registry, RegistryName::new("github"));
        assert_eq!(info.id.owner(), "org");
        assert_eq!(info.id.repo(), "repo");
    }

    #[test]
    fn resolve_to_clone_info_url_unknown_registry() {
        let info = resolve_to_clone_info(&parse("https://example.com/org/repo.git")).unwrap();
        assert_eq!(info.url.to_string(), "https://example.com/org/repo.git");
        assert_eq!(info.registry, RegistryName::new("unknown"));
        assert_eq!(info.id.repo(), "repo");
    }

    #[test]
    fn resolve_to_clone_info_ssh_url() {
        let info = resolve_to_clone_info(&parse("git@github.com:org/repo.git")).unwrap();
        assert_eq!(info.url.to_string(), "git@github.com:org/repo.git");
        assert_eq!(info.registry, RegistryName::new("github"));
        assert_eq!(info.id.owner(), "org");
        assert_eq!(info.id.repo(), "repo");
    }

    #[test]
    fn resolve_to_clone_info_registry_shorthand() {
        let info = resolve_to_clone_info(&parse("github/cwalv/repoweave")).unwrap();
        assert_eq!(
            info.url.to_string(),
            "https://github.com/cwalv/repoweave.git"
        );
        assert_eq!(info.registry, RegistryName::new("github"));
        assert_eq!(info.id.owner(), "cwalv");
        assert_eq!(info.id.repo(), "repoweave");
    }

    #[test]
    fn resolve_to_clone_info_three_part_shorthand() {
        let info = resolve_to_clone_info(&parse("gitlab/org/proj")).unwrap();
        assert_eq!(info.url.to_string(), "https://gitlab.com/org/proj.git");
        assert_eq!(info.registry, RegistryName::new("gitlab"));
        assert_eq!(info.id.owner(), "org");
        assert_eq!(info.id.repo(), "proj");
    }

    #[test]
    fn resolve_to_clone_info_passes_an_scp_url_on_an_unknown_host_through() {
        let info = resolve_to_clone_info(&parse("git@git.example.com:org/repo")).unwrap();
        assert_eq!(info.url.as_str(), "git@git.example.com:org/repo");
    }

    #[test]
    fn resolve_to_clone_info_refuses_a_plain_path_naming_its_file_url() {
        let err = resolve_to_clone_info(&parse("/srv/repos/x")).unwrap_err();
        assert!(
            format!("{err:#}").contains("file:///srv/repos/x"),
            "the refusal names the spelling to write instead: {err:#}"
        );
    }

    // -----------------------------------------------------------------------
    // CloneUrl::names_same_remote
    // -----------------------------------------------------------------------

    fn recorded(s: &str) -> CloneUrl {
        match RecordedRemote::read(s.to_owned()) {
            RecordedRemote::Url(url) => url,
            RecordedRemote::RelativePath(path) => panic!("{path} read as a relative path"),
        }
    }

    #[test]
    fn a_recorded_relative_path_is_not_a_url() {
        for path in ["../up.git", "up.git", "github/acme/x", "./x", "sub/dir:x"] {
            assert!(
                matches!(
                    RecordedRemote::read(path.to_owned()),
                    RecordedRemote::RelativePath(p) if p == path
                ),
                "{path}"
            );
        }
        for url in [
            "git@github.com:a/b.git",
            "host:org/repo",
            "https://h/a/b",
            "ssh://h/a",
            "file:///srv/x",
            "/srv/x",
            r"C:\x",
            r"\\server\share\x",
        ] {
            assert!(
                matches!(RecordedRemote::read(url.to_owned()), RecordedRemote::Url(_)),
                "{url}"
            );
        }
    }

    fn same(a: &str, b: &str) -> bool {
        recorded(a).names_same_remote(&recorded(b))
    }

    #[test]
    fn shorthand_resolves_to_the_remote_its_url_names() {
        let resolved = resolve_to_clone_info(&parse("github/acme/x")).unwrap().url;
        for spelling in [
            "https://github.com/acme/x.git",
            "https://github.com/acme/x",
            "git@github.com:acme/x.git",
        ] {
            assert!(
                resolved.names_same_remote(&recorded(spelling)),
                "{spelling}"
            );
        }
    }

    #[test]
    fn a_recorded_absolute_path_is_held_as_its_file_url() {
        assert_eq!(recorded("/srv/repos/x").as_str(), "file:///srv/repos/x");
        assert_eq!(recorded(r"C:\repos\x").as_str(), "file:///C:/repos/x");
        assert_eq!(
            recorded("https://github.com/a/b").as_str(),
            "https://github.com/a/b"
        );
    }

    #[test]
    fn same_remote_strip_dot_git() {
        assert!(same("https://github.com/a/b.git", "https://github.com/a/b"));
    }

    #[test]
    fn same_remote_ssh_vs_https() {
        assert!(same("git@github.com:a/b.git", "https://github.com/a/b.git"));
    }

    #[test]
    fn same_remote_trailing_slash() {
        assert!(same("https://github.com/a/b/", "https://github.com/a/b"));
    }

    #[test]
    fn same_remote_encoded_file_url_and_the_bare_path_it_encodes() {
        assert!(same(
            "file:///srv/my%20repos/caf%C3%A9/100%25/a%2Bb%40c",
            "/srv/my repos/café/100%/a+b@c"
        ));
    }

    /// git records a clone's source path as `origin` verbatim, so a Windows
    /// clone made from a temp-dir root with a `/`-joined tail carries both
    /// separators, while `rwv member add` is handed the `file://` URL.
    #[test]
    fn same_remote_a_drive_letter_path_in_either_separator_and_its_file_url() {
        let url = "file:///C:/Users/runneradmin/AppData/Local/Temp/.tmpYVOHxo/ours/remotes/lib.git";
        for path in [
            r"C:\Users\runneradmin\AppData\Local\Temp\.tmpYVOHxo\ours/remotes/lib.git",
            r"C:\Users\runneradmin\AppData\Local\Temp\.tmpYVOHxo\ours\remotes\lib.git",
            "C:/Users/runneradmin/AppData/Local/Temp/.tmpYVOHxo/ours/remotes/lib.git",
            r"c:\users\runneradmin\appdata\local\temp\.tmpyvohxo\ours\remotes\lib",
        ] {
            assert!(same(path, url), "{path} vs {url}");
            assert!(same(url, path), "{url} vs {path}");
        }
    }

    /// An origin recorded from a resolved Windows path can hold the verbatim
    /// spelling; it names the remote its plain spelling names.
    #[test]
    fn same_remote_a_verbatim_origin_and_its_plain_spelling() {
        assert!(same(r"\\?\C:\a\b", r"C:\a\b"));
        assert!(same(r"\\?\C:\a\b", "file:///C:/a/b"));
        assert!(same(
            r"\\?\UNC\server\share\lib.git",
            r"\\server\share\lib.git"
        ));
    }

    #[test]
    fn same_remote_a_unc_path_and_its_host_file_url() {
        assert!(same(
            r"\\server\share\My Repos\lib.git",
            "file://server/share/My%20Repos/lib.git"
        ));
    }

    #[test]
    fn not_same_remote_a_unc_share_and_an_https_host_of_the_same_name() {
        assert!(!same(
            r"\\server\share\lib.git",
            "https://server/share/lib.git"
        ));
        assert!(!same(
            "file://server/share/lib.git",
            "https://server/share/lib.git"
        ));
    }

    #[test]
    fn not_same_remote_on_different_drives() {
        assert!(!same(
            r"D:\Users\dev\lib.git",
            "file:///C:/Users/dev/lib.git"
        ));
    }

    /// Off a drive letter or a UNC share, `\` is filename content.
    #[test]
    fn same_remote_reads_a_backslash_in_a_posix_path_as_content() {
        assert!(!same(r"/srv/a\b/lib.git", "file:///srv/a/b/lib.git"));
        assert!(same(r"/srv/a\b/lib.git", "file:///srv/a%5Cb/lib.git"));
    }

    #[test]
    fn not_same_remote_different_repos() {
        assert!(!same(
            "https://github.com/a/b.git",
            "https://github.com/a/c.git"
        ));
    }

    #[test]
    fn resolve_to_clone_info_rejects_invalid() {
        assert!(resolve_to_clone_info(&parse("not-a-valid-source")).is_err());
    }

    #[test]
    fn resolve_to_clone_info_rejects_four_part() {
        assert!(resolve_to_clone_info(&parse("a/b/c/d")).is_err());
    }

    // -----------------------------------------------------------------------
    // derive_local_path_from_url
    // -----------------------------------------------------------------------

    #[test]
    fn derive_path_from_file_url() {
        let url = format!(
            "file://{}",
            std::env::temp_dir().join("foo/bar/remote.git").display()
        );
        let path = derive_local_path_from_url(&url).unwrap();
        assert_eq!(path, PathBuf::from("local/bar/remote"));
    }

    #[test]
    fn derive_path_strips_git_suffix() {
        let path = derive_local_path_from_url("file:///srv/repos/owner/repo.git").unwrap();
        assert_eq!(path, PathBuf::from("local/owner/repo"));
    }

    #[test]
    fn derive_path_no_git_suffix() {
        let path = derive_local_path_from_url("file:///srv/repos/owner/repo").unwrap();
        assert_eq!(path, PathBuf::from("local/owner/repo"));
    }

    #[test]
    fn derive_path_https_url() {
        let path = derive_local_path_from_url("https://example.com/owner/repo.git").unwrap();
        assert_eq!(path, PathBuf::from("example.com/owner/repo"));
    }

    #[test]
    fn derive_path_trailing_slash() {
        let path = derive_local_path_from_url("file:///srv/repos/owner/repo/").unwrap();
        assert_eq!(path, PathBuf::from("local/owner/repo"));
    }

    #[test]
    fn derive_path_single_segment_returns_none() {
        assert!(derive_local_path_from_url("file:///repo").is_none());
    }

    #[test]
    fn derive_path_no_scheme_returns_none() {
        assert!(derive_local_path_from_url("/some/path").is_none());
    }

    #[test]
    fn derive_path_empty_returns_none() {
        assert!(derive_local_path_from_url("").is_none());
    }

    #[test]
    fn derive_path_unknown_host_gets_registry_segment() {
        // The bug this pins: a host no built-in registry recognizes must
        // still produce the three-segment shape, not bare `owner/repo` —
        // the shape that used to escape into the workspace-root level.
        let path = derive_local_path_from_url("https://git.corp.example/team/repo.git").unwrap();
        assert_eq!(path, PathBuf::from("git.corp.example/team/repo"));
    }

    #[test]
    fn derive_path_strips_userinfo_and_port_from_host() {
        let path =
            derive_local_path_from_url("https://user@git.corp.example:8443/team/repo.git").unwrap();
        assert_eq!(path, PathBuf::from("git.corp.example/team/repo"));
    }

    #[test]
    fn derive_path_ssh_scheme_unknown_host_gets_registry_segment() {
        let path = derive_local_path_from_url("ssh://git@git.corp.example/team/repo.git").unwrap();
        assert_eq!(path, PathBuf::from("git.corp.example/team/repo"));
    }

    // -----------------------------------------------------------------------
    // placement
    // -----------------------------------------------------------------------

    #[test]
    fn placement_of_https_url_reads_local_path() {
        let p = placement(&parse("https://github.com/owner/repo.git")).unwrap();
        assert_eq!(p.as_str(), "github/owner/repo");
    }

    #[test]
    fn placement_of_three_part_shorthand_reads_local_path() {
        let p = placement(&parse("github/acme/x")).unwrap();
        assert_eq!(p.as_str(), "github/acme/x");
    }

    #[test]
    fn placement_of_two_part_shorthand_refuses_no_default() {
        // A registry-less two-part shorthand has no default registry to
        // place under; `run_add`'s refusal is what owns this absence.
        assert!(placement(&parse("cwalv/repoweave")).is_none());
    }

    #[test]
    fn placement_of_unmatched_host_url_falls_back_to_host_segment() {
        let p = placement(&parse("https://git.corp.example/team/repo.git")).unwrap();
        assert_eq!(p.as_str(), "git.corp.example/team/repo");
    }

    #[test]
    fn placement_of_file_url_falls_back_to_local_segment() {
        let p = placement(&parse("file:///srv/repos/owner/repo.git")).unwrap();
        assert_eq!(p.as_str(), "local/owner/repo");
    }

    #[test]
    fn placement_of_non_url_non_shorthand_is_none() {
        assert!(placement(&parse("not a url or shorthand")).is_none());
    }

    #[test]
    fn placement_result_distinguishes_no_match_from_an_invalid_derived_path() {
        assert!(matches!(
            placement_result(&parse("not a url or shorthand")),
            Err(PlacementError::NoMatch)
        ));
        // The registry matches and a path is derived; the derived path itself
        // fails RepoPath's own validation.
        assert!(matches!(
            placement_result(&parse("github/owner/re\\po")),
            Err(PlacementError::Invalid(_))
        ));
    }

    // -----------------------------------------------------------------------
    // creation surface
    // -----------------------------------------------------------------------

    /// A fixture registry declaring a parameter no built-in registry has, so
    /// a check that reads it from a hardcoded literal instead of from
    /// [`Registry::creation_params`] has something to disagree with.
    struct FixtureRegistry {
        registry_name: RegistryName,
    }

    const FIXTURE_PARAMS: &[ParamSpec] = &[
        ParamSpec {
            name: "owner",
            required: true,
            kind: ParamKind::Text,
            help: "owner",
        },
        ParamSpec {
            name: "widget_count",
            required: true,
            kind: ParamKind::Text,
            help: "how many widgets",
        },
    ];

    impl Registry for FixtureRegistry {
        fn name(&self) -> &RegistryName {
            &self.registry_name
        }
        fn matches(&self, _raw: &str) -> Option<RepoUrl> {
            None
        }
        fn clone_url(&self, _id: &RepoId) -> Option<CloneUrl> {
            None
        }
        fn creation_params(&self) -> &[ParamSpec] {
            FIXTURE_PARAMS
        }
        fn plan_creation(&self, params: &ParamMap) -> Result<CreationPlan, CreationParamError> {
            check_creation_params(FIXTURE_PARAMS, params)?;
            Ok(CreationPlan {
                url: CloneUrl("https://fixture.example/owner/widget.git".to_owned()),
                vcs: VcsType::Git,
                upstream: Upstream::Named,
            })
        }
    }

    /// The missing-parameter check is driven by [`Registry::creation_params`],
    /// not by a literal list of names — a registry declaring a parameter no
    /// built-in registry has still gets it reported as missing when absent.
    #[test]
    fn a_fixture_registrys_own_declared_parameter_is_reported_missing() {
        let fixture = FixtureRegistry {
            registry_name: RegistryName::new("fixture"),
        };
        let mut params = ParamMap::new();
        params.insert("owner", "acme");
        // widget_count is declared but not supplied.
        match fixture.plan_creation(&params) {
            Err(CreationParamError::Missing(missing)) => {
                assert_eq!(missing, vec!["widget_count"]);
            }
            other => panic!("expected Missing([\"widget_count\"]), got {other:?}"),
        }
    }

    /// The full-supply case for the same fixture: every declared parameter
    /// present is exactly what `plan_creation` needs, nothing more.
    #[test]
    fn a_fixture_registrys_own_declared_parameters_are_sufficient() {
        let fixture = FixtureRegistry {
            registry_name: RegistryName::new("fixture"),
        };
        let mut params = ParamMap::new();
        params.insert("owner", "acme");
        params.insert("widget_count", "3");
        assert!(fixture.plan_creation(&params).is_ok());
    }

    /// AC8: every `creation_params()` entry round-trips through that
    /// registry's own `plan_creation`, and no name outside the slice is
    /// accepted. Non-vacuity: at least one registry must declare at least
    /// one parameter, or this pin would pass by having nothing to check.
    #[test]
    fn every_builtin_registrys_declared_params_round_trip_through_its_own_plan_creation() {
        let registries = builtin_registries();
        let mut total_params = 0usize;
        for reg in &registries {
            let specs = reg.creation_params();
            total_params += specs.len();

            let mut full = ParamMap::new();
            for spec in specs {
                full.insert(spec.name, "/x");
            }
            assert!(
                reg.plan_creation(&full).is_ok(),
                "{}'s own declared parameters must be sufficient for its own \
                 plan_creation",
                reg.name().as_str()
            );

            let mut with_unrecognized = full;
            with_unrecognized.insert("not-a-declared-param", "y");
            assert!(
                matches!(
                    reg.plan_creation(&with_unrecognized),
                    Err(CreationParamError::Unrecognized(_))
                ),
                "{} must reject a parameter its own creation_params() does not \
                 declare",
                reg.name().as_str()
            );
        }
        assert!(
            total_params > 0,
            "non-vacuity: at least one built-in registry must declare a \
             creation parameter"
        );
    }

    // -----------------------------------------------------------------------
    // LocalRegistry::plan_creation
    // -----------------------------------------------------------------------

    fn local_reg() -> LocalRegistry {
        LocalRegistry {
            registry_name: RegistryName::new("local"),
        }
    }

    /// `rwv member add --new` against a Windows-shaped `root` must mint a clonable
    /// URL, not `file://C:\...\owner\repo` (backslashes, and `C:` read as
    /// authority for want of a third slash).
    #[test]
    fn plan_creation_mints_a_clonable_url_for_a_windows_shaped_root() {
        let mut params = ParamMap::new();
        params.insert(
            "root",
            r"C:\Users\runneradmin\AppData\Local\Temp\.tmp8MlRUw\lab",
        );
        params.insert("owner", "acme");
        params.insert("repo", "fresh");

        let plan = local_reg().plan_creation(&params).unwrap();

        assert_eq!(
            plan.url.to_string(),
            "file:///C:/Users/runneradmin/AppData/Local/Temp/.tmp8MlRUw/lab/acme/fresh"
        );
        assert!(!plan.url.to_string().contains('\\'));
    }

    #[test]
    fn plan_creation_mints_a_unc_root_as_a_host_url() {
        let mut params = ParamMap::new();
        params.insert("root", r"\\server\share");
        params.insert("owner", "o");
        params.insert("repo", "r");

        let plan = local_reg().plan_creation(&params).unwrap();

        assert_eq!(plan.url.to_string(), "file://server/share/o/r");
    }

    #[test]
    fn plan_creation_refuses_a_relative_root() {
        for root in ["../up", "rel/dir", "", "~/x"] {
            let mut params = ParamMap::new();
            params.insert("root", root);
            params.insert("owner", "o");
            params.insert("repo", "r");

            assert!(
                matches!(
                    local_reg().plan_creation(&params),
                    Err(CreationParamError::NotAbsolute("root"))
                ),
                "root {root:?}"
            );
        }
    }
}
