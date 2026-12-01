//! What a verb left undone on this run that it does on others, and the verb
//! that does it.
//!
//! Which verb authors files and which runs install hooks depends on where it
//! runs and how it was called, and readers mispredict it. So a verb that skips
//! one of those side effects says so in one line, naming the remedy, and puts
//! the same fact in its `--json` envelope as a record. A run that skipped
//! nothing prints nothing.

use crate::integration::{Integration, IssueSource, MissingTool};
use crate::manifest::ProjectName;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One materialization side effect a verb skipped on this run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkippedEffect {
    pub effect: Effect,
    /// The integration whose part of `effect` was skipped; absent when the
    /// whole effect was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integration: Option<String>,
    pub reason: SkipReason,
    /// The command that performs the effect.
    pub remedy: String,
}

/// The side effect that did not happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Effect {
    /// The integrations' install hooks (`npm install`, `uv sync`, `cargo
    /// fetch`, …).
    InstallHooks,
    /// Regenerating the integrations' managed and generated files.
    IntegrationFiles,
    /// Refreshing the weave root's links onto the project's files.
    WeaveRootLinks,
    /// Activating a cloned project: selecting it, surfacing its links and
    /// running its install hooks.
    Activation,
}

/// Why the effect did not happen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SkipReason {
    /// `--no-materialize` was passed.
    NoMaterialize,
    /// An authoring verb ran inside a workweave, where it runs no hooks.
    InsideWorkweave,
    /// The CLI the integration's hook drives is not on `PATH`.
    ToolMissing { tool: String },
    /// The integration's table says `install = false`.
    InstallDisabled,
    /// The integration's hook ran and failed, and the verb went on because
    /// running hooks is not its job. `stop` is the command that
    /// stops the hook running.
    HookFailed { error: String, stop: String },
    /// The verb acted on a project the weave root does not present.
    NotPresented { project: ProjectName },
    /// `rwv update --remote` was narrowed by `--role` or `--repo`.
    Narrowed,
    /// A project was already active, so the verb selected none.
    ProjectAlreadyActive { project: ProjectName },
}

impl SkippedEffect {
    /// The install hooks, all of them, skipped for `reason`.
    pub fn install_hooks(reason: SkipReason) -> Self {
        let remedy = match &reason {
            SkipReason::NotPresented { project } => format!("rwv activate {project}"),
            _ => "rwv materialize".to_string(),
        };
        Self {
            effect: Effect::InstallHooks,
            integration: None,
            reason,
            remedy,
        }
    }

    /// `integration`'s hook, skipped because `missing` is not on `PATH`.
    pub fn tool_missing(integration: &dyn Integration, missing: MissingTool) -> Self {
        Self {
            effect: Effect::InstallHooks,
            integration: Some(integration.name().to_string()),
            reason: SkipReason::ToolMissing {
                tool: missing.tool().name().to_string(),
            },
            remedy: "rwv materialize".to_string(),
        }
    }

    /// `integration`'s hook, skipped because its table says `install = false`.
    pub fn install_disabled(integration: &dyn Integration) -> Self {
        Self {
            effect: Effect::InstallHooks,
            integration: Some(integration.name().to_string()),
            reason: SkipReason::InstallDisabled,
            remedy: format!("rwv integration set {} install true", integration.name()),
        }
    }

    /// `integration`'s hook, which failed with `error` at a verb that goes on.
    pub fn hook_failed(integration: &str, error: String) -> Self {
        Self {
            effect: Effect::InstallHooks,
            integration: Some(integration.to_string()),
            reason: SkipReason::HookFailed {
                error,
                stop: format!("rwv integration set {integration} install false"),
            },
            remedy: "rwv materialize".to_string(),
        }
    }

    /// The links and the hooks of `project`, which the weave root does not
    /// present, so an authoring verb regenerated its files and stopped there.
    pub fn not_presented(project: &ProjectName) -> [Self; 2] {
        let reason = SkipReason::NotPresented {
            project: project.clone(),
        };
        [
            Self {
                effect: Effect::WeaveRootLinks,
                integration: None,
                reason: reason.clone(),
                remedy: format!("rwv activate {project}"),
            },
            Self::install_hooks(reason),
        ]
    }

    /// The regeneration and the hooks a narrowed `rwv update --remote` leaves alone.
    pub fn narrowed() -> [Self; 2] {
        [
            Self {
                effect: Effect::IntegrationFiles,
                integration: None,
                reason: SkipReason::Narrowed,
                remedy: "rwv doctor --fix".to_string(),
            },
            Self::install_hooks(SkipReason::Narrowed),
        ]
    }

    /// A clone of `fetched` that activated nothing because `active`
    /// already was.
    pub fn activation_while_active(active: &ProjectName, fetched: &ProjectName) -> Self {
        Self {
            effect: Effect::Activation,
            integration: None,
            reason: SkipReason::ProjectAlreadyActive {
                project: active.clone(),
            },
            remedy: format!("rwv activate {fetched}"),
        }
    }

    /// An update that ran no hooks because `active` was already
    /// active and it selected nothing.
    pub fn hooks_while_active(active: &ProjectName) -> Self {
        Self::install_hooks(SkipReason::ProjectAlreadyActive {
            project: active.clone(),
        })
    }

    fn source(&self) -> IssueSource {
        match &self.integration {
            Some(name) => IssueSource::integration(name),
            None => IssueSource::Core,
        }
    }

    /// The one line an operator reads for this skip.
    pub fn line(&self) -> String {
        self.line_for("clone")
    }

    /// [`Self::line`] for a skipped activation of the verb `verb`; every other
    /// skip reads the same whichever verb it is.
    pub fn line_for(&self, verb: &str) -> String {
        let remedy = &self.remedy;
        let why = match &self.reason {
            SkipReason::ToolMissing { tool } => {
                return format!(
                    "[warning: {}] {}: {tool} is not on PATH, so this integration's install \
                     hook did not run; install {tool}, then run `{remedy}`",
                    crate::integration::IssueKind::ToolMissing.tag(),
                    self.source()
                )
            }
            SkipReason::InstallDisabled => {
                let source = self.source();
                return format!(
                    "[skipped] {source}: the install hook did not run (`install = false` in \
                     `[integrations.{source}]`); `{remedy}` turns it back on"
                );
            }
            SkipReason::HookFailed {
                error: failure,
                stop,
            } => {
                return format!(
                    "[warning] {}: the install hook failed, and this verb went on without it: \
                     {failure}; `{remedy}` retries it once the host is ready, and `{stop}` \
                     stops it running",
                    self.source()
                );
            }
            SkipReason::ProjectAlreadyActive { project } if self.effect == Effect::Activation => {
                return format!(
                    "rwv {verb}: skipping auto-activate (project '{project}' already active); \
                     `{remedy}` selects it and runs its install hooks"
                )
            }
            SkipReason::ProjectAlreadyActive { project } => {
                format!("project `{project}` is the one presented here, and aligning its members runs none")
            }
            SkipReason::NoMaterialize => "--no-materialize".to_string(),
            SkipReason::InsideWorkweave => {
                "an authoring verb runs none inside a workweave".to_string()
            }
            SkipReason::NotPresented { project } => {
                format!("`{project}` is not the project this weave root presents")
            }
            SkipReason::Narrowed => "the update was narrowed by --role or --repo".to_string(),
        };
        let (what, does) = match self.effect {
            Effect::InstallHooks => ("the install hooks did not run", "runs them"),
            Effect::IntegrationFiles => (
                "the integration files were not regenerated",
                "regenerates them",
            ),
            Effect::WeaveRootLinks => ("the weave-root links were not refreshed", "refreshes them"),
            Effect::Activation => ("the cloned project was not activated", "activates it"),
        };
        format!(
            "[skipped] {}: {what} ({why}); `{remedy}` {does}",
            self.source()
        )
    }

    /// Print [`Self::line`] on stderr, where a verb's stdout may be a machine's.
    pub fn report(&self) {
        eprintln!("{}", self.line());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::NpmWorkspaces;

    #[test]
    fn a_missing_tool_names_the_integration_and_the_tool_apart() {
        let skip = SkippedEffect::tool_missing(&NpmWorkspaces, MissingTool::of::<NpmWorkspaces>());

        assert_eq!(skip.integration.as_deref(), Some("npm-workspaces"));
        assert_eq!(
            skip.reason,
            SkipReason::ToolMissing {
                tool: "npm".to_string()
            }
        );
        assert!(
            skip.line()
                .starts_with("[warning: tool-missing] npm-workspaces: npm is not on PATH"),
            "got: {}",
            skip.line()
        );
    }

    #[test]
    fn a_failed_hook_names_both_ways_out() {
        let line = SkippedEffect::hook_failed("uv-workspace", "no Python.h".to_string()).line();
        assert!(
            line.contains("uv-workspace: the install hook failed"),
            "got: {line}"
        );
        assert!(line.contains("no Python.h"), "got: {line}");
        assert!(line.contains("`rwv materialize`"), "got: {line}");
        assert!(
            line.contains("`rwv integration set uv-workspace install false`"),
            "got: {line}"
        );
    }

    #[test]
    fn a_skip_no_integration_owns_is_reported_by_core() {
        let line = SkippedEffect::install_hooks(SkipReason::NoMaterialize).line();
        assert!(line.starts_with("[skipped] core: "), "got: {line}");
    }
}
