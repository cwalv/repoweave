//! Runner functions that drive integrations through activation, check, and
//! deactivation lifecycles.
//!
//! The shared enablement-check and error-capture logic lives in
//! `for_each_enabled`, which each runner delegates to. Per-integration
//! context construction is handled by [`IntegrationContextBase::build_context`].
//! Errors from individual integrations are captured as `Issue`s rather than
//! aborting — one integration failing should not prevent others from running.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use crate::activate::HooksPermit;
use crate::integration::{
    is_enabled, HookOutcome, Integration, IntegrationContextBase, Issue, IssueKind, IssueMessage,
    IssueSource, Severity,
};
use crate::manifest::{IntegrationConfig, Manifest, RepoEntry, RepoPath};
use crate::skipped::SkippedEffect;

/// The manifest filenames `integrations` detect repos by, deduplicated across
/// the ecosystems that share one (npm and pnpm both read `package.json`).
///
/// This is the detection cache's vocabulary, and the integrations about to run
/// are the only thing that decides it.
pub fn detection_vocabulary(integrations: &[&dyn Integration]) -> BTreeSet<String> {
    let mut vocabulary = BTreeSet::new();
    for integration in integrations {
        for manifest_file in integration.detection_manifests() {
            vocabulary.insert((*manifest_file).to_string());
        }
    }
    vocabulary
}

/// Build a detection cache covering every filename `integrations` declare in
/// [`Integration::detection_manifests`].
///
/// `repos` may be any iterator of `(&RepoPath, &RepoEntry)` pairs — callers
/// should pass `manifest.iter_entries()` rather than `&manifest.repositories`
/// directly.
pub fn build_detection_cache<'a>(
    integrations: &[&dyn Integration],
    workspace_root: &Path,
    repos: impl IntoIterator<
        Item = (
            &'a crate::manifest::RepoPath,
            &'a crate::manifest::RepoEntry,
        ),
    >,
) -> HashMap<String, Vec<String>> {
    let repos: Vec<(RepoPath, RepoEntry)> = repos
        .into_iter()
        .map(|(rp, e)| (rp.clone(), e.clone()))
        .collect();
    detection_vocabulary(integrations)
        .into_iter()
        .map(|manifest_file| {
            let paths = crate::integration::detect_repos_with_manifest_impl(
                workspace_root,
                &repos,
                &manifest_file,
            );
            (manifest_file, paths)
        })
        .collect()
}

/// Active repos the manifest declares whose directory is not on disk under
/// `workspace_root`, sorted.
///
/// The counterpart to [`build_detection_cache`]'s presence gate, one level
/// up: an active repo with no directory is not *pending* for the
/// integrations, it is invisible — absent from every detection list and so
/// from every managed member list authored off one. A caller about to author
/// over a non-empty result would not write a smaller-but-honest file, it
/// would drop those repos from the file it overwrites.
pub fn missing_active_members<'a>(
    workspace_root: &Path,
    repos: impl IntoIterator<Item = (&'a RepoPath, &'a RepoEntry)>,
) -> Vec<String> {
    let mut missing: Vec<String> = repos
        .into_iter()
        .filter(|(_, e)| e.role.is_active())
        .filter(|(rp, _)| !workspace_root.join(rp.as_path()).exists())
        .map(|(rp, _)| rp.as_str().to_string())
        .collect();
    missing.sort();
    missing
}

/// The integrations `manifest` enables, each paired with the config it runs
/// under: the `integrations:` entry keyed by its own `name()`, or
/// `default_config` when the manifest has no entry.
///
/// The single statement of what "enabled" means for a run. Drivers whose
/// per-integration work reduces to `Vec<Issue>` go through
/// `for_each_enabled`; a caller that needs anything else out of each
/// integration iterates this rather than re-deriving the lookup and the gate.
pub fn enabled_integrations<'a>(
    integrations: &'a [&'a dyn Integration],
    manifest: &'a Manifest,
    default_config: &'a IntegrationConfig,
) -> impl Iterator<Item = (&'a dyn Integration, &'a IntegrationConfig)> + 'a {
    integrations.iter().filter_map(move |integration| {
        let config = manifest
            .integrations
            .get(integration.name())
            .unwrap_or(default_config);
        is_enabled(*integration, config).then_some((*integration, config))
    })
}

/// What a disabled integration's ownership is still written onto in this
/// checkout, per integration that has anything left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisabledIntegrationArtifacts {
    pub integration: String,
    /// Non-empty, in the integration's own order.
    pub paths: Vec<crate::integration::OwnedPath>,
}

/// The integrations `manifest` disables that still have content on disk.
///
/// The complement of [`enabled_integrations`], and the only caller that asks a
/// disabled integration anything. Disablement withdraws the justification for
/// the content but not the content, and the answer comes from ownership
/// evidence present right now — so nothing has to have recorded which
/// integrations were enabled last time.
pub fn disabled_integration_artifacts(
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
) -> Vec<DisabledIntegrationArtifacts> {
    let default_config = IntegrationConfig::default();
    integrations
        .iter()
        .filter(|integration| {
            let config = manifest
                .integrations
                .get(integration.name())
                .unwrap_or(&default_config);
            !is_enabled(**integration, config)
        })
        .filter_map(|integration| {
            let config = manifest
                .integrations
                .get(integration.name())
                .unwrap_or(&default_config);
            let ctx = ctx_base.build_context(config, manifest);
            let paths = integration.owned_paths_on_disk(&ctx);
            (!paths.is_empty()).then(|| DisabledIntegrationArtifacts {
                integration: integration.name().to_string(),
                paths,
            })
        })
        .collect()
}

/// Iterate over enabled integrations, calling `f` for each one. Errors
/// returned by `f` are captured as `Issue`s with `Severity::Error` so that
/// one failing integration does not prevent others from running.
fn for_each_enabled(
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    mut f: impl FnMut(&dyn Integration, &IntegrationConfig) -> Result<Vec<Issue>, anyhow::Error>,
) -> Vec<Issue> {
    let default_config = IntegrationConfig::default();
    let mut issues = Vec::new();

    for (integration, config) in enabled_integrations(integrations, manifest, &default_config) {
        match f(integration, config) {
            Ok(new_issues) => issues.extend(new_issues),
            Err(e) => {
                issues.push(Issue {
                    source: IssueSource::integration(integration.name()),
                    severity: Severity::Error,
                    message: IssueMessage::of_error(&e),
                    kind: IssueKind::IntegrationFailed,
                    safe_to_fix: true,
                });
            }
        }
    }

    issues
}

/// Run activation for each enabled integration, collecting issues.
///
/// If an integration's `activate()` returns an error, the error is captured
/// as an `Issue` with `Severity::Error` and execution continues with the
/// remaining integrations.
pub fn run_activations(
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
) -> Vec<Issue> {
    for_each_enabled(integrations, manifest, |integration, config| {
        let ctx = ctx_base.build_context(config, manifest);
        integration
            .activate(&ctx)
            .map_err(|e| e.context("activation failed"))
    })
}

/// Run checks for each enabled integration, collecting issues, and name each
/// pair of rivals `manifest` enables together.
///
/// If an integration's `check()` returns an error, the error is captured
/// as an `Issue` with `Severity::Error` and execution continues.
pub fn run_checks(
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
) -> Vec<Issue> {
    let mut issues = enabled_rival_issues(integrations, manifest);
    issues.extend(for_each_enabled(
        integrations,
        manifest,
        |integration, config| {
            let ctx = ctx_base.build_context(config, manifest);
            integration
                .check(&ctx)
                .map_err(|e| e.context("check failed"))
        },
    ));
    issues
}

/// Whether `a` and `b` are rivals, as either one declares it.
pub fn are_rivals(a: &dyn Integration, b: &dyn Integration) -> bool {
    a.rivals().contains(&b.name()) || b.rivals().contains(&a.name())
}

/// The enabled integrations `integration` is a rival of under `manifest`.
pub fn enabled_rivals_of(
    integration: &dyn Integration,
    integrations: &[&dyn Integration],
    manifest: &Manifest,
) -> Vec<String> {
    let default_config = IntegrationConfig::default();
    enabled_integrations(integrations, manifest, &default_config)
        .filter(|(other, _)| other.name() != integration.name() && are_rivals(integration, *other))
        .map(|(other, _)| other.name().to_owned())
        .collect()
}

/// One error finding per pair of rival integrations `manifest` enables
/// together, naming the two settings that end it.
pub fn enabled_rival_issues(integrations: &[&dyn Integration], manifest: &Manifest) -> Vec<Issue> {
    let default_config = IntegrationConfig::default();
    let enabled: Vec<&dyn Integration> =
        enabled_integrations(integrations, manifest, &default_config)
            .map(|(integration, _)| integration)
            .collect();
    let mut issues = Vec::new();
    for (i, a) in enabled.iter().enumerate() {
        for b in &enabled[i + 1..] {
            if !are_rivals(*a, *b) {
                continue;
            }
            issues.push(Issue {
                source: IssueSource::integration(a.name()),
                severity: Severity::Error,
                message: rival_message(a.name(), b.name()).into(),
                kind: IssueKind::ConfigRejected,
                safe_to_fix: false,
            });
        }
    }
    issues
}

/// Why `a` and `b` cannot both be enabled, and the two ways out.
pub fn rival_message(a: &str, b: &str) -> String {
    format!(
        "{a} and {b} are both enabled, and they drive the same members with \
         different tools, each with its own lock and install; their hooks are not run. \
         Turn one off: `rwv integration set-enabled {b} false` or \
         `rwv integration set-enabled {a} false`"
    )
}

/// The `malformed-settings` findings `check()` raises for enabled integrations:
/// those whose `[integrations.<name>]` block does not deserialize into the
/// settings type they declare.
///
/// Such an integration cannot say what it generates or surfaces — its
/// declaration hooks read the same settings and answer empty — so a caller
/// concluding anything from the absence of its declarations is reading a parse
/// failure as a fact. An integration whose `check()` does not deserialize its
/// settings is not in this set.
pub fn malformed_settings(
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
) -> Vec<Issue> {
    run_checks(integrations, manifest, ctx_base)
        .into_iter()
        .filter(|issue| issue.kind == IssueKind::MalformedSettings)
        .collect()
}

/// Run verify hooks for each enabled integration, collecting issues.
///
/// Called from context verbs (`rwv activate`, `rwv clone`, `rwv update`, workweave-create):
/// the verb verifies and surfaces (creates/repairs symlinks) — it never
/// authors integration content. Drift between on-disk content and what
/// `activate()` would produce is reported as `Issue`s (typically
/// `Severity::Warning`). The recovery hatch is `rwv doctor --fix`, which
/// calls `run_activations`.
pub fn run_verifications(
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
) -> Vec<Issue> {
    for_each_enabled(integrations, manifest, |integration, config| {
        let ctx = ctx_base.build_context(config, manifest);
        integration
            .verify(&ctx)
            .map_err(|e| e.context("verify failed"))
    })
}

/// Run the member-incompatibility predicate for each enabled integration,
/// collecting the informational findings.
///
/// **The single collection point for the category** — `rwv doctor`'s standing
/// observation arm and `rwv update --remote`'s post-MOVE report both come through here,
/// so the two surfacings cannot diverge in policy. Neither gates on the result:
/// the findings are reports.
///
/// Integrations with no predicate return `None` and contribute nothing (see
/// `Integration::member_incompatibility`).
pub fn run_member_incompatibilities(
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
) -> Vec<Issue> {
    for_each_enabled(integrations, manifest, |integration, config| {
        let ctx = ctx_base.build_context(config, manifest);
        let found = integration
            .member_incompatibility(&ctx)
            .map_err(|e| e.context("member-incompatibility check failed"))?;
        Ok(found.into_iter().map(|m| m.into_issue()).collect())
    })
}

/// Run activate hooks for each enabled integration, collecting issues.
///
/// Called from `rwv activate` after `run_activations` writes the
/// generated config files, with the [`HooksPermit`] its gate minted. Each
/// integration's `activate_hook()` runs ecosystem install commands (e.g.,
/// `npm install`, `uv sync`). If a hook returns an error, it is captured as an
/// `Issue` and execution continues. A hook whose tool is not on `PATH`
/// contributes a warning, never an error: nothing ran, so nothing failed.
pub fn run_activate_hooks(
    permit: HooksPermit,
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
) -> HookRun {
    let _ = permit;
    let mut skipped = Vec::new();
    let issues = for_each_enabled(integrations, manifest, |integration, config| {
        let ctx = ctx_base.build_context(config, manifest);
        if !config.installs() {
            if integration.hook_has_work(&ctx).unwrap_or(true) {
                skipped.push(SkippedEffect::install_disabled(integration));
            }
            return Ok(Vec::new());
        }
        let outcome = integration
            .activate_hook(&ctx)
            .map_err(|e| e.context("activate hook failed"))?;
        if let HookOutcome::ToolMissing(missing) = outcome {
            skipped.push(SkippedEffect::tool_missing(integration, missing));
        }
        Ok(Vec::new())
    });
    HookRun { issues, skipped }
}

/// Whether any enabled integration's install hook would run its tool. A hook
/// that cannot say counts as one that would.
pub fn any_hook_has_work(
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
) -> bool {
    let default_config = IntegrationConfig::default();
    let has_work = enabled_integrations(integrations, manifest, &default_config).any(
        |(integration, config)| {
            config.installs()
                && integration
                    .hook_has_work(&ctx_base.build_context(config, manifest))
                    .unwrap_or(true)
        },
    );
    has_work
}

/// What [`run_activate_hooks`] came back with.
pub struct HookRun {
    /// What the hooks that ran reported, a failure among them as an error.
    pub issues: Vec<Issue>,
    /// The hooks that did not run because their tool is not on `PATH`.
    pub skipped: Vec<SkippedEffect>,
}

/// Run [`Integration::fit_to_host`] for each enabled integration, collecting a
/// failure as an issue so the remaining integrations still run.
pub fn run_host_fits(
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
) -> Vec<Issue> {
    for_each_enabled(integrations, manifest, |integration, config| {
        let ctx = ctx_base.build_context(config, manifest);
        integration
            .fit_to_host(&ctx)
            .map_err(|e| e.context("fitting to this host failed"))?;
        Ok(Vec::new())
    })
}

/// [`Integration::per_weave_files`] of each enabled integration.
pub fn per_weave_files(
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
) -> Vec<String> {
    let default_config = IntegrationConfig::default();
    enabled_integrations(integrations, manifest, &default_config)
        .flat_map(|(integration, config)| {
            integration.per_weave_files(&ctx_base.build_context(config, manifest))
        })
        .collect()
}

/// Run deactivation for each enabled integration, collecting issues.
///
/// Deactivation only needs the root path (no per-integration context).
/// If an integration's `deactivate()` returns an error, it is captured
/// as an `Issue` and execution continues.
pub fn run_deactivations(
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    root: &Path,
) -> Vec<Issue> {
    for_each_enabled(integrations, manifest, |integration, _config| {
        integration
            .deactivate(root)
            .map_err(|e| e.context("deactivation failed"))?;
        Ok(Vec::new())
    })
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integration::{IntegrationContext, MissingTool};
    use crate::integrations::PnpmWorkspaces;
    use crate::manifest::{ProjectName, RepoEntry, RepoPath};
    use crate::vcs::{RawRefName, TrackingRef};
    use crate::workspace::WorkspaceSession;
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    // -- Mock integration -----------------------------------------------------

    #[derive(Clone)]
    struct MockIntegration {
        name: String,
        default_enabled: bool,
        activate_err: Option<String>,
        check_issues: Vec<Issue>,
        check_err: Option<String>,
        deactivate_err: Option<String>,
        lock_err: Option<String>,
        hook_outcome: HookOutcome,
        call_log: Arc<Mutex<Vec<(String, String)>>>,
    }

    impl MockIntegration {
        fn new(name: &str, default_enabled: bool) -> Self {
            Self {
                name: name.to_string(),
                default_enabled,
                activate_err: None,
                check_issues: Vec::new(),
                check_err: None,
                deactivate_err: None,
                lock_err: None,
                hook_outcome: HookOutcome::Done,
                call_log: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn with_activate_err(mut self, msg: &str) -> Self {
            self.activate_err = Some(msg.to_string());
            self
        }

        fn with_check_err(mut self, msg: &str) -> Self {
            self.check_err = Some(msg.to_string());
            self
        }

        fn with_check_issues(mut self, issues: Vec<Issue>) -> Self {
            self.check_issues = issues;
            self
        }

        fn with_deactivate_err(mut self, msg: &str) -> Self {
            self.deactivate_err = Some(msg.to_string());
            self
        }

        fn with_hook_outcome(mut self, outcome: HookOutcome) -> Self {
            self.hook_outcome = outcome;
            self
        }

        fn with_lock_err(mut self, msg: &str) -> Self {
            self.lock_err = Some(msg.to_string());
            self
        }

        fn calls(&self) -> Vec<(String, String)> {
            self.call_log.lock().unwrap().clone()
        }
    }

    impl Integration for MockIntegration {
        fn name(&self) -> &str {
            &self.name
        }

        fn default_enabled(&self) -> bool {
            self.default_enabled
        }

        fn activate(&self, ctx: &IntegrationContext) -> anyhow::Result<Vec<Issue>> {
            self.call_log.lock().unwrap().push((
                "activate".into(),
                format!("project={}", ctx.project().as_str()),
            ));
            if let Some(ref msg) = self.activate_err {
                anyhow::bail!("{msg}");
            }
            Ok(Vec::new())
        }

        fn deactivate(&self, root: &Path) -> anyhow::Result<()> {
            self.call_log
                .lock()
                .unwrap()
                .push(("deactivate".into(), format!("root={}", root.display())));
            if let Some(ref msg) = self.deactivate_err {
                anyhow::bail!("{msg}");
            }
            Ok(())
        }

        fn check(&self, ctx: &IntegrationContext) -> anyhow::Result<Vec<Issue>> {
            self.call_log.lock().unwrap().push((
                "check".into(),
                format!("project={}", ctx.project().as_str()),
            ));
            if let Some(ref msg) = self.check_err {
                anyhow::bail!("{msg}");
            }
            Ok(self.check_issues.clone())
        }

        fn activate_hook(&self, ctx: &IntegrationContext) -> anyhow::Result<HookOutcome> {
            self.call_log.lock().unwrap().push((
                "activate_hook".into(),
                format!("project={}", ctx.project().as_str()),
            ));
            if let Some(ref msg) = self.lock_err {
                anyhow::bail!("{msg}");
            }
            Ok(self.hook_outcome)
        }
    }

    // -- Helpers --------------------------------------------------------------

    fn make_manifest(integration_configs: BTreeMap<String, IntegrationConfig>) -> Manifest {
        let mut repos = BTreeMap::new();
        repos.insert(
            RepoPath::new("github/acme/server").expect("known-safe literal"),
            RepoEntry {
                vcs_type: crate::manifest::VcsType::Git,
                url: "https://github.com/acme/server.git".parse().unwrap(),
                branch: TrackingRef::parse(RawRefName::new("main")).unwrap(),
                role: crate::manifest::Role::Owned,
                recurse_submodules: crate::manifest::SubmoduleRecursion::Recurse,
                history: None,
            },
        );
        Manifest {
            history: None,
            repositories: repos,
            integrations: integration_configs,
            workweave: None,
        }
    }

    // ========================================================================
    // run_activations tests
    // ========================================================================

    #[test]
    fn activations_runs_enabled_skips_disabled() {
        let enabled = MockIntegration::new("cargo", true);
        let disabled = MockIntegration::new("npm", false);
        let integrations: Vec<&dyn Integration> = vec![&enabled, &disabled];

        let manifest = make_manifest(BTreeMap::new());
        let project = ProjectName::new("test-project").unwrap();
        let cache = HashMap::new();
        let session = WorkspaceSession::new(Path::new("/workspace"));
        let ctx_base = IntegrationContextBase::new(&session, &project, &cache, None);

        let issues = run_activations(&integrations, &manifest, &ctx_base);
        assert!(issues.is_empty());

        assert_eq!(enabled.calls().len(), 1);
        assert_eq!(enabled.calls()[0].0, "activate");
        assert!(disabled.calls().is_empty());
    }

    #[test]
    fn activations_config_override_enables_disabled() {
        let integration = MockIntegration::new("npm", false);
        let integrations: Vec<&dyn Integration> = vec![&integration];

        let mut configs = BTreeMap::new();
        configs.insert(
            "npm".to_string(),
            IntegrationConfig::from_toml("enabled = true"),
        );
        let manifest = make_manifest(configs);
        let project = ProjectName::new("test-project").unwrap();
        let cache = HashMap::new();
        let session = WorkspaceSession::new(Path::new("/workspace"));
        let ctx_base = IntegrationContextBase::new(&session, &project, &cache, None);

        let issues = run_activations(&integrations, &manifest, &ctx_base);
        assert!(issues.is_empty());
        assert_eq!(integration.calls().len(), 1);
    }

    #[test]
    fn activations_config_override_disables_enabled() {
        let integration = MockIntegration::new("cargo", true);
        let integrations: Vec<&dyn Integration> = vec![&integration];

        let mut configs = BTreeMap::new();
        configs.insert(
            "cargo".to_string(),
            IntegrationConfig::from_toml("enabled = false"),
        );
        let manifest = make_manifest(configs);
        let project = ProjectName::new("test-project").unwrap();
        let cache = HashMap::new();
        let session = WorkspaceSession::new(Path::new("/workspace"));
        let ctx_base = IntegrationContextBase::new(&session, &project, &cache, None);

        let issues = run_activations(&integrations, &manifest, &ctx_base);
        assert!(issues.is_empty());
        assert!(integration.calls().is_empty());
    }

    #[test]
    fn activations_error_captured_as_issue_others_still_run() {
        let failing = MockIntegration::new("cargo", true).with_activate_err("kaboom");
        let succeeding = MockIntegration::new("npm", true);
        let integrations: Vec<&dyn Integration> = vec![&failing, &succeeding];

        let manifest = make_manifest(BTreeMap::new());
        let project = ProjectName::new("test-project").unwrap();
        let cache = HashMap::new();
        let session = WorkspaceSession::new(Path::new("/workspace"));
        let ctx_base = IntegrationContextBase::new(&session, &project, &cache, None);

        let issues = run_activations(&integrations, &manifest, &ctx_base);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].source, IssueSource::integration("cargo"));
        assert_eq!(issues[0].severity, Severity::Error);
        assert!(issues[0].message.to_string().contains("kaboom"));

        // succeeding integration should still have been called
        assert_eq!(succeeding.calls().len(), 1);
        assert_eq!(succeeding.calls()[0].0, "activate");
    }

    #[test]
    fn activations_passes_correct_config_per_integration() {
        let cargo = MockIntegration::new("cargo", true);
        let npm = MockIntegration::new("npm", true);
        let integrations: Vec<&dyn Integration> = vec![&cargo, &npm];

        let mut configs = BTreeMap::new();
        configs.insert(
            "cargo".to_string(),
            IntegrationConfig::from_toml("enabled = true"),
        );
        // npm gets default config (no entry)
        let manifest = make_manifest(configs);
        let project = ProjectName::new("test-project").unwrap();
        let cache = HashMap::new();
        let session = WorkspaceSession::new(Path::new("/workspace"));
        let ctx_base = IntegrationContextBase::new(&session, &project, &cache, None);

        let issues = run_activations(&integrations, &manifest, &ctx_base);
        assert!(issues.is_empty());

        // Both should have been called since both are default_enabled=true
        assert_eq!(cargo.calls().len(), 1);
        assert_eq!(npm.calls().len(), 1);
    }

    // ========================================================================
    // run_checks tests
    // ========================================================================

    #[test]
    fn checks_collects_issues_from_all_integrations() {
        let cargo = MockIntegration::new("cargo", true).with_check_issues(vec![Issue {
            source: IssueSource::integration("cargo"),
            severity: Severity::Warning,
            message: "missing dep".into(),
            kind: IssueKind::ToolMissing,
            safe_to_fix: true,
        }]);
        let npm = MockIntegration::new("npm", true).with_check_issues(vec![Issue {
            source: IssueSource::integration("npm"),
            severity: Severity::Error,
            message: "lockfile mismatch".into(),
            kind: IssueKind::ManagedFileDrift,
            safe_to_fix: true,
        }]);
        let integrations: Vec<&dyn Integration> = vec![&cargo, &npm];

        let manifest = make_manifest(BTreeMap::new());
        let project = ProjectName::new("test-project").unwrap();
        let cache = HashMap::new();
        let session = WorkspaceSession::new(Path::new("/workspace"));
        let ctx_base = IntegrationContextBase::new(&session, &project, &cache, None);

        let issues = run_checks(&integrations, &manifest, &ctx_base);
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0].source, IssueSource::integration("cargo"));
        assert_eq!(issues[1].source, IssueSource::integration("npm"));
    }

    #[test]
    fn checks_skips_disabled_integrations() {
        let disabled = MockIntegration::new("cargo", false);
        let integrations: Vec<&dyn Integration> = vec![&disabled];

        let manifest = make_manifest(BTreeMap::new());
        let project = ProjectName::new("test-project").unwrap();
        let cache = HashMap::new();
        let session = WorkspaceSession::new(Path::new("/workspace"));
        let ctx_base = IntegrationContextBase::new(&session, &project, &cache, None);

        let issues = run_checks(&integrations, &manifest, &ctx_base);
        assert!(issues.is_empty());
        assert!(disabled.calls().is_empty());
    }

    #[test]
    fn checks_error_captured_others_still_run() {
        let failing = MockIntegration::new("cargo", true).with_check_err("check exploded");
        let succeeding = MockIntegration::new("npm", true).with_check_issues(vec![Issue {
            source: IssueSource::integration("npm"),
            severity: Severity::Warning,
            message: "minor issue".into(),
            kind: IssueKind::ToolMissing,
            safe_to_fix: true,
        }]);
        let integrations: Vec<&dyn Integration> = vec![&failing, &succeeding];

        let manifest = make_manifest(BTreeMap::new());
        let project = ProjectName::new("test-project").unwrap();
        let cache = HashMap::new();
        let session = WorkspaceSession::new(Path::new("/workspace"));
        let ctx_base = IntegrationContextBase::new(&session, &project, &cache, None);

        let issues = run_checks(&integrations, &manifest, &ctx_base);
        assert_eq!(issues.len(), 2);
        // First issue is the error from "cargo"
        assert_eq!(issues[0].source, IssueSource::integration("cargo"));
        assert_eq!(issues[0].severity, Severity::Error);
        assert!(issues[0].message.to_string().contains("check exploded"));
        // Second is the normal issue from "npm"
        assert_eq!(issues[1].source, IssueSource::integration("npm"));
        assert_eq!(issues[1].severity, Severity::Warning);
    }

    // ========================================================================
    // run_deactivations tests
    // ========================================================================

    #[test]
    fn deactivations_runs_enabled_skips_disabled() {
        let enabled = MockIntegration::new("cargo", true);
        let disabled = MockIntegration::new("npm", false);
        let integrations: Vec<&dyn Integration> = vec![&enabled, &disabled];

        let manifest = make_manifest(BTreeMap::new());
        let root = Path::new("/workspace");

        let issues = run_deactivations(&integrations, &manifest, root);
        assert!(issues.is_empty());

        assert_eq!(enabled.calls().len(), 1);
        assert_eq!(enabled.calls()[0].0, "deactivate");
        assert!(disabled.calls().is_empty());
    }

    #[test]
    fn deactivations_error_captured_others_still_run() {
        let failing = MockIntegration::new("cargo", true).with_deactivate_err("cleanup failed");
        let succeeding = MockIntegration::new("npm", true);
        let integrations: Vec<&dyn Integration> = vec![&failing, &succeeding];

        let manifest = make_manifest(BTreeMap::new());
        let root = Path::new("/workspace");

        let issues = run_deactivations(&integrations, &manifest, root);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].source, IssueSource::integration("cargo"));
        assert!(issues[0].message.to_string().contains("cleanup failed"));

        assert_eq!(succeeding.calls().len(), 1);
        assert_eq!(succeeding.calls()[0].0, "deactivate");
    }

    #[test]
    fn deactivations_passes_root_to_integration() {
        let integration = MockIntegration::new("cargo", true);
        let integrations: Vec<&dyn Integration> = vec![&integration];

        let manifest = make_manifest(BTreeMap::new());
        let root = Path::new("/my/workspace");

        let issues = run_deactivations(&integrations, &manifest, root);
        assert!(issues.is_empty());

        let calls = integration.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1, "root=/my/workspace");
    }

    // ========================================================================
    // run_activate_hooks tests
    // ========================================================================

    #[test]
    fn activate_hooks_runs_enabled_skips_disabled() {
        let enabled = MockIntegration::new("cargo", true);
        let disabled = MockIntegration::new("npm", false);
        let integrations: Vec<&dyn Integration> = vec![&enabled, &disabled];

        let manifest = make_manifest(BTreeMap::new());
        let project = ProjectName::new("test-project").unwrap();
        let cache = HashMap::new();
        let session = WorkspaceSession::new(Path::new("/workspace"));
        let ctx_base = IntegrationContextBase::new(&session, &project, &cache, None);

        let issues =
            run_activate_hooks(HooksPermit::granted(), &integrations, &manifest, &ctx_base).issues;
        assert!(issues.is_empty());

        let enabled_calls: Vec<_> = enabled
            .calls()
            .into_iter()
            .filter(|(m, _)| m == "activate_hook")
            .collect();
        assert_eq!(enabled_calls.len(), 1);
        assert!(disabled.calls().is_empty());
    }

    #[test]
    fn activate_hooks_error_captured_others_still_run() {
        let failing = MockIntegration::new("cargo", true).with_lock_err("install command failed");
        let succeeding = MockIntegration::new("npm", true);
        let integrations: Vec<&dyn Integration> = vec![&failing, &succeeding];

        let manifest = make_manifest(BTreeMap::new());
        let project = ProjectName::new("test-project").unwrap();
        let cache = HashMap::new();
        let session = WorkspaceSession::new(Path::new("/workspace"));
        let ctx_base = IntegrationContextBase::new(&session, &project, &cache, None);

        let issues =
            run_activate_hooks(HooksPermit::granted(), &integrations, &manifest, &ctx_base).issues;
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].source, IssueSource::integration("cargo"));
        assert_eq!(issues[0].severity, Severity::Error);
        assert!(issues[0]
            .message
            .to_string()
            .contains("install command failed"));

        // succeeding integration should still have been called
        let npm_hook_calls: Vec<_> = succeeding
            .calls()
            .into_iter()
            .filter(|(m, _)| m == "activate_hook")
            .collect();
        assert_eq!(npm_hook_calls.len(), 1);
    }

    #[test]
    fn activate_hooks_tool_missing_is_a_skip_and_others_still_run() {
        let toolless = MockIntegration::new("pnpm-workspaces", true)
            .with_hook_outcome(HookOutcome::ToolMissing(MissingTool::of::<PnpmWorkspaces>()));
        let succeeding = MockIntegration::new("npm", true);
        let integrations: Vec<&dyn Integration> = vec![&toolless, &succeeding];

        let manifest = make_manifest(BTreeMap::new());
        let project = ProjectName::new("test-project").unwrap();
        let cache = HashMap::new();
        let session = WorkspaceSession::new(Path::new("/workspace"));
        let ctx_base = IntegrationContextBase::new(&session, &project, &cache, None);

        let run = run_activate_hooks(HooksPermit::granted(), &integrations, &manifest, &ctx_base);
        assert!(run.issues.is_empty(), "a missing tool is no failure");
        assert_eq!(
            run.skipped,
            vec![SkippedEffect::tool_missing(
                &toolless,
                MissingTool::of::<PnpmWorkspaces>()
            )],
            "the skipped hook is recorded, naming its tool"
        );

        let npm_hook_calls = succeeding
            .calls()
            .into_iter()
            .filter(|(m, _)| m == "activate_hook")
            .count();
        assert_eq!(npm_hook_calls, 1);
    }

    #[test]
    fn activate_hooks_config_override_enables_disabled() {
        let integration = MockIntegration::new("npm", false);
        let integrations: Vec<&dyn Integration> = vec![&integration];

        let mut configs = BTreeMap::new();
        configs.insert(
            "npm".to_string(),
            IntegrationConfig::from_toml("enabled = true"),
        );
        let manifest = make_manifest(configs);
        let project = ProjectName::new("test-project").unwrap();
        let cache = HashMap::new();
        let session = WorkspaceSession::new(Path::new("/workspace"));
        let ctx_base = IntegrationContextBase::new(&session, &project, &cache, None);

        let issues =
            run_activate_hooks(HooksPermit::granted(), &integrations, &manifest, &ctx_base).issues;
        assert!(issues.is_empty());

        let hook_calls: Vec<_> = integration
            .calls()
            .into_iter()
            .filter(|(m, _)| m == "activate_hook")
            .collect();
        assert_eq!(hook_calls.len(), 1);
    }

    #[test]
    fn activate_hooks_passes_correct_project() {
        let integration = MockIntegration::new("cargo", true);
        let integrations: Vec<&dyn Integration> = vec![&integration];

        let manifest = make_manifest(BTreeMap::new());
        let project = ProjectName::new("my-special-project").unwrap();
        let cache = HashMap::new();
        let session = WorkspaceSession::new(Path::new("/workspace"));
        let ctx_base = IntegrationContextBase::new(&session, &project, &cache, None);

        let issues =
            run_activate_hooks(HooksPermit::granted(), &integrations, &manifest, &ctx_base).issues;
        assert!(issues.is_empty());

        let hook_calls: Vec<_> = integration
            .calls()
            .into_iter()
            .filter(|(m, _)| m == "activate_hook")
            .collect();
        assert_eq!(hook_calls.len(), 1);
        assert_eq!(hook_calls[0].1, "project=my-special-project");
    }
}
