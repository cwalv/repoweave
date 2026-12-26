//! `rwv setup` — register Claude Code integration for this user.
//!
//! Subcommands:
//! - `claude`: Register `rwv prime` as a Claude Code hook in
//!   `~/.claude/settings.json` (SessionStart + PreCompact) and
//!   `rwv workweave --claude-hook` under WorktreeCreate/WorktreeRemove. No
//!   hook scripts are written to disk. Idempotent.

use anyhow::Context;
use serde_json::Value;
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// rwv setup claude
// ---------------------------------------------------------------------------

/// The command string registered as a hook.
const HOOK_COMMAND: &str = "rwv prime";

/// The command registered for WorktreeCreate and WorktreeRemove hooks.
/// A single binary handles both events by reading `hook_event_name` from stdin JSON.
const WORKWEAVE_HOOK_COMMAND: &str = "rwv workweave --claude-hook";

/// A Claude Code hook event, spelled the way Claude Code names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum HookEvent {
    SessionStart,
    PreCompact,
    WorktreeCreate,
    WorktreeRemove,
}

impl HookEvent {
    /// The events `rwv prime` is registered under.
    pub const PRIME: [Self; 2] = [Self::SessionStart, Self::PreCompact];

    /// The events `rwv workweave --claude-hook` handles.
    pub const WORKWEAVE: [Self; 2] = [Self::WorktreeCreate, Self::WorktreeRemove];
}

impl std::fmt::Display for HookEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&crate::wire_token::wire_token(self))
    }
}

/// Resolve `~/.claude/settings.json`.
fn claude_settings_path() -> anyhow::Result<PathBuf> {
    let home = std::env::home_dir().context("home directory not available")?;
    Ok(home.join(".claude").join("settings.json"))
}

fn installed_hooks() -> impl Iterator<Item = (HookEvent, &'static str)> {
    let prime = HookEvent::PRIME.into_iter().map(|e| (e, HOOK_COMMAND));
    let workweave = HookEvent::WORKWEAVE
        .into_iter()
        .map(|e| (e, WORKWEAVE_HOOK_COMMAND));
    prime.chain(workweave)
}

/// Run `rwv setup claude`.
pub fn claude() -> anyhow::Result<()> {
    claude_inner(&claude_settings_path()?)
}

/// Run `rwv setup claude --uninstall`.
pub fn claude_uninstall() -> anyhow::Result<()> {
    claude_uninstall_at(&claude_settings_path()?)
}

/// Implementation that accepts an explicit path (for testing).
pub fn claude_uninstall_at(settings_path: &Path) -> anyhow::Result<()> {
    if !settings_path.exists() {
        outln!("No settings.json found — nothing to do.");
        return Ok(());
    }

    let content = std::fs::read_to_string(settings_path)
        .with_context(|| format!("failed to read {}", settings_path.display()))?;
    let mut root: Value = serde_json::from_str(&content)
        .with_context(|| format!("invalid JSON in {}", settings_path.display()))?;

    let root_obj = root
        .as_object_mut()
        .context("settings.json root is not an object")?;

    let hooks_obj = match root_obj.get_mut("hooks").and_then(|h| h.as_object_mut()) {
        Some(obj) => obj,
        None => {
            outln!("No hooks registered — nothing to do.");
            return Ok(());
        }
    };

    let mut removed_count = 0usize;
    for (hook_event, command) in installed_hooks() {
        let event = hook_event.to_string();
        let Some(arr) = hooks_obj.get_mut(&event).and_then(|v| v.as_array_mut()) else {
            continue;
        };
        let mut emptied_groups = Vec::new();
        for (at, group) in arr.iter_mut().enumerate() {
            if let Some(hook_entries) = group.get_mut("hooks").and_then(|h| h.as_array_mut()) {
                let before = hook_entries.len();
                hook_entries.retain(|h| h.get("command").and_then(|c| c.as_str()) != Some(command));
                if hook_entries.len() < before {
                    removed_count += before - hook_entries.len();
                    if hook_entries.is_empty() {
                        emptied_groups.push(at);
                    }
                }
            }
        }
        for at in emptied_groups.iter().rev() {
            arr.remove(*at);
        }
        if !emptied_groups.is_empty() && arr.is_empty() {
            hooks_obj.remove(&event);
        }
    }
    if removed_count > 0 && hooks_obj.is_empty() {
        root_obj.remove("hooks");
    }

    if removed_count > 0 {
        let output = serde_json::to_string_pretty(&root)?;
        crate::durable_file::replace_operators(settings_path, format!("{output}\n").as_bytes())
            .with_context(|| format!("failed to write {}", settings_path.display()))?;
        outln!(
            "Removed {} rwv hook entr{} from {}",
            removed_count,
            if removed_count == 1 { "y" } else { "ies" },
            settings_path.display()
        );
    } else {
        outln!("No rwv hooks found — nothing to do.");
    }

    Ok(())
}

/// Implementation that accepts an explicit path (for testing).
pub fn claude_at(settings_path: &Path) -> anyhow::Result<()> {
    claude_inner(settings_path)
}

fn claude_inner(settings_path: &Path) -> anyhow::Result<()> {
    if !settings_path.exists() {
        crate::refuse!(
            crate::refusal::RefusalKind::ClaudeSettingsMissing,
            "{} does not exist. Please run Claude Code at least once to create it.",
            settings_path.display()
        );
    }

    // Read and parse settings.json.
    let content = std::fs::read_to_string(settings_path)
        .with_context(|| format!("failed to read {}", settings_path.display()))?;
    let mut root: Value = serde_json::from_str(&content)
        .with_context(|| format!("invalid JSON in {}", settings_path.display()))?;

    let hooks = root
        .as_object_mut()
        .context("settings.json root is not an object")?
        .entry("hooks")
        .or_insert_with(|| Value::Object(serde_json::Map::new()));

    let hooks_obj = hooks
        .as_object_mut()
        .context("\"hooks\" is not an object")?;

    let mut changed = false;

    // Register `rwv prime` for SessionStart + PreCompact.
    for event in HookEvent::PRIME {
        if ensure_command_hook_registered(hooks_obj, &event.to_string(), HOOK_COMMAND) {
            changed = true;
        }
    }

    // Register `rwv workweave --claude-hook` for WorktreeCreate + WorktreeRemove.
    // The same command handles both events by reading hook_event_name from stdin JSON.
    for event in HookEvent::WORKWEAVE {
        if ensure_command_hook_registered(hooks_obj, &event.to_string(), WORKWEAVE_HOOK_COMMAND) {
            changed = true;
        }
    }

    if changed {
        let output = serde_json::to_string_pretty(&root)?;
        crate::durable_file::replace_operators(settings_path, format!("{output}\n").as_bytes())
            .with_context(|| format!("failed to write {}", settings_path.display()))?;
        outln!("Registered rwv hooks in {}", settings_path.display());
    } else {
        outln!("rwv hooks up to date — nothing to do.");
    }

    Ok(())
}

/// Ensure `command` is present in the hook array for `event`.
/// Returns `true` if the array was modified.
fn ensure_command_hook_registered(
    hooks: &mut serde_json::Map<String, Value>,
    event: &str,
    command: &str,
) -> bool {
    let entries = hooks
        .entry(event.to_string())
        .or_insert_with(|| Value::Array(vec![]));

    let arr = match entries.as_array_mut() {
        Some(a) => a,
        None => return false, // unexpected shape — leave it alone
    };

    // Already present in any group?
    for group in arr.iter() {
        if group_contains_command(group, command) {
            return false;
        }
    }

    // Append to existing catch-all group (matcher == ""), or create one.
    let hook_entry = serde_json::json!({
        "type": "command",
        "command": command
    });

    let catchall = arr.iter_mut().find(|g| {
        g.get("matcher")
            .and_then(|m| m.as_str())
            .map(|m| m.is_empty())
            .unwrap_or(false)
    });

    match catchall {
        Some(group) => {
            if let Some(hooks_arr) = group.get_mut("hooks").and_then(|h| h.as_array_mut()) {
                hooks_arr.push(hook_entry);
            }
        }
        None => {
            arr.push(serde_json::json!({
                "matcher": "",
                "hooks": [hook_entry]
            }));
        }
    }

    true
}

/// Check whether a matcher-group already contains the given command.
fn group_contains_command(group: &Value, command: &str) -> bool {
    group
        .get("hooks")
        .and_then(|h| h.as_array())
        .map(|hooks| {
            hooks.iter().any(|h| {
                h.get("command")
                    .and_then(|c| c.as_str())
                    .map(|c| c == command)
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_events_are_spelled_the_way_claude_code_names_them() {
        let spelled: Vec<String> = HookEvent::PRIME
            .into_iter()
            .chain(HookEvent::WORKWEAVE)
            .map(|event| event.to_string())
            .collect();
        assert_eq!(
            spelled,
            [
                "SessionStart",
                "PreCompact",
                "WorktreeCreate",
                "WorktreeRemove"
            ]
        );
        assert_eq!(
            serde_json::from_str::<HookEvent>("\"WorktreeCreate\"").unwrap(),
            HookEvent::WorktreeCreate
        );
        assert!(serde_json::from_str::<HookEvent>("\"worktree-create\"").is_err());
    }

    /// Helper: call claude_at with a temp settings path.
    fn claude_at_tmp(settings_path: &Path) -> anyhow::Result<()> {
        claude_at(settings_path)
    }

    // -- claude subcommand tests ------------------------------------------------

    #[test]
    fn claude_errors_if_settings_missing() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        let result = claude_at_tmp(&path);
        assert!(result.is_err());
        assert!(
            result.unwrap_err().to_string().contains("does not exist"),
            "should mention file does not exist"
        );
    }

    #[test]
    fn claude_adds_hooks_to_empty_settings() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        std::fs::write(&path, "{}").unwrap();

        claude_at_tmp(&path).unwrap();

        let content: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();

        // rwv prime registered for SessionStart + PreCompact
        for event in HookEvent::PRIME {
            let event = event.to_string();
            let arr = content["hooks"][&event].as_array().unwrap();
            assert!(!arr.is_empty(), "{event} should have hooks");
            let found = arr.iter().any(|g| {
                g["hooks"]
                    .as_array()
                    .map(|hs| {
                        hs.iter()
                            .any(|h| h["command"].as_str() == Some(HOOK_COMMAND))
                    })
                    .unwrap_or(false)
            });
            assert!(found, "{event} should contain rwv prime");
        }

        // Workweave hook events registered with rwv workweave --claude-hook
        for event in HookEvent::WORKWEAVE {
            assert!(
                content["hooks"][event.to_string()].as_array().is_some(),
                "{event} should be registered"
            );
        }
    }

    #[test]
    fn claude_does_not_install_hook_scripts() {
        // rwv setup claude no longer installs shell scripts — it registers
        // `rwv workweave --claude-hook` directly in settings.json.
        let tmp = crate::tempdir().unwrap();
        let settings_path = tmp.path().join("settings.json");
        let hooks_dir = tmp.path().join("hooks");
        std::fs::write(&settings_path, "{}").unwrap();

        claude_at(&settings_path).unwrap();

        // hooks_dir should NOT have been created (no scripts to install).
        assert!(
            !hooks_dir.exists(),
            "hooks_dir should not be created when using --claude-hook"
        );
    }

    #[test]
    fn claude_workweave_hooks_registered_in_settings() {
        let tmp = crate::tempdir().unwrap();
        let settings_path = tmp.path().join("settings.json");
        std::fs::write(&settings_path, "{}").unwrap();

        claude_at(&settings_path).unwrap();

        let content: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();

        for event in HookEvent::WORKWEAVE {
            let arr = content["hooks"][event.to_string()]
                .as_array()
                .unwrap_or_else(|| panic!("{event} should be present"));
            let found = arr.iter().any(|g| {
                g["hooks"]
                    .as_array()
                    .map(|hs| {
                        hs.iter()
                            .any(|h| h["command"].as_str() == Some(WORKWEAVE_HOOK_COMMAND))
                    })
                    .unwrap_or(false)
            });
            assert!(
                found,
                "{event} should contain command {WORKWEAVE_HOOK_COMMAND}"
            );
        }
    }

    #[test]
    fn claude_appends_to_existing_catchall() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&serde_json::json!({
                "hooks": {
                    "SessionStart": [
                        {
                            "matcher": "",
                            "hooks": [
                                { "type": "command", "command": "bd prime" }
                            ]
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        claude_at_tmp(&path).unwrap();

        let content: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();

        // SessionStart: appended to existing catch-all
        let session_hooks = content["hooks"]["SessionStart"][0]["hooks"]
            .as_array()
            .unwrap();
        assert_eq!(session_hooks.len(), 2);
        assert_eq!(session_hooks[0]["command"], "bd prime");
        assert_eq!(session_hooks[1]["command"], HOOK_COMMAND);

        // PreCompact: new group created
        let pre_compact = content["hooks"]["PreCompact"].as_array().unwrap();
        assert_eq!(pre_compact.len(), 1);
    }

    #[test]
    fn claude_idempotent() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        std::fs::write(&path, "{}").unwrap();

        claude_at_tmp(&path).unwrap();
        let first = std::fs::read_to_string(&path).unwrap();

        claude_at_tmp(&path).unwrap();
        let second = std::fs::read_to_string(&path).unwrap();

        assert_eq!(first, second, "second run should not change the file");
    }

    #[test]
    fn claude_idempotent_across_groups() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        // rwv prime already in a non-catch-all group
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&serde_json::json!({
                "hooks": {
                    "SessionStart": [
                        {
                            "matcher": "special",
                            "hooks": [
                                { "type": "command", "command": HOOK_COMMAND }
                            ]
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        claude_at_tmp(&path).unwrap();

        let content: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let session_arr = content["hooks"]["SessionStart"].as_array().unwrap();
        assert_eq!(session_arr.len(), 1, "should not add a second group");

        // PreCompact should have been added
        assert!(content["hooks"]["PreCompact"].as_array().is_some());
    }

    #[test]
    fn claude_preserves_other_settings() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&serde_json::json!({
                "attribution": { "commit": "" },
                "permissions": { "defaultMode": "bypassPermissions" }
            }))
            .unwrap(),
        )
        .unwrap();

        claude_at_tmp(&path).unwrap();

        let content: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(content["attribution"]["commit"], "");
        assert_eq!(content["permissions"]["defaultMode"], "bypassPermissions");
        assert!(content["hooks"]["SessionStart"].as_array().is_some());
    }

    // -- claude_uninstall tests ------------------------------------------------

    fn uninstall_at_tmp(settings_path: &Path) -> anyhow::Result<()> {
        claude_uninstall_at(settings_path)
    }

    #[test]
    fn claude_uninstall_removes_rwv_hooks() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        // Settings with both rwv hooks and a non-rwv hook (bd prime).
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&serde_json::json!({
                "hooks": {
                    "SessionStart": [
                        {
                            "matcher": "",
                            "hooks": [
                                { "type": "command", "command": "bd prime" },
                                { "type": "command", "command": "rwv prime" }
                            ]
                        }
                    ],
                    "PreCompact": [
                        {
                            "matcher": "",
                            "hooks": [
                                { "type": "command", "command": "rwv prime" }
                            ]
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        uninstall_at_tmp(&path).unwrap();

        let content: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();

        // bd prime should still be present
        let session_hooks = content["hooks"]["SessionStart"][0]["hooks"]
            .as_array()
            .unwrap();
        assert_eq!(session_hooks.len(), 1);
        assert_eq!(session_hooks[0]["command"], "bd prime");

        // PreCompact had only rwv hooks — event key should be gone
        assert!(content["hooks"]["PreCompact"].is_null());
    }

    #[test]
    fn claude_uninstall_keeps_hooks_install_did_not_write() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        let kept = serde_json::json!({
            "hooks": {
                "SessionStart": [
                    { "matcher": "", "hooks": [
                        { "type": "command", "command": "rwv prime --no-suppress" },
                        { "type": "command", "command": "rwv prime" }
                    ] }
                ],
                "Stop": [
                    { "matcher": "", "hooks": [
                        { "type": "command", "command": "rwv prime" }
                    ] }
                ]
            }
        });
        std::fs::write(&path, serde_json::to_string_pretty(&kept).unwrap()).unwrap();

        uninstall_at_tmp(&path).unwrap();

        let content: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            content["hooks"]["SessionStart"][0]["hooks"],
            serde_json::json!([{ "type": "command", "command": "rwv prime --no-suppress" }])
        );
        assert_eq!(content["hooks"]["Stop"], kept["hooks"]["Stop"]);
    }

    #[test]
    fn claude_uninstall_cleans_empty_events() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        // All hooks in every event are rwv hooks — all event keys should be removed.
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&serde_json::json!({
                "hooks": {
                    "SessionStart": [
                        {
                            "matcher": "",
                            "hooks": [
                                { "type": "command", "command": "rwv prime" }
                            ]
                        }
                    ],
                    "WorktreeCreate": [
                        {
                            "matcher": "",
                            "hooks": [
                                { "type": "command", "command": "rwv workweave --claude-hook" }
                            ]
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        uninstall_at_tmp(&path).unwrap();

        let content: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        // Both event keys should be gone.
        assert!(content["hooks"]["SessionStart"].is_null());
        assert!(content["hooks"]["WorktreeCreate"].is_null());
    }

    #[test]
    fn claude_uninstall_preserves_other_settings() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&serde_json::json!({
                "attribution": { "commit": "" },
                "permissions": { "defaultMode": "bypassPermissions" },
                "hooks": {
                    "SessionStart": [
                        {
                            "matcher": "",
                            "hooks": [
                                { "type": "command", "command": "rwv prime" }
                            ]
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        uninstall_at_tmp(&path).unwrap();

        let content: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(content["attribution"]["commit"], "");
        assert_eq!(content["permissions"]["defaultMode"], "bypassPermissions");
    }

    #[test]
    fn claude_uninstall_noop_when_no_hooks() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&serde_json::json!({
                "permissions": { "defaultMode": "bypassPermissions" }
            }))
            .unwrap(),
        )
        .unwrap();

        let before = std::fs::read_to_string(&path).unwrap();
        uninstall_at_tmp(&path).unwrap();
        let after = std::fs::read_to_string(&path).unwrap();

        // File should be unchanged (no hooks key, nothing to do).
        assert_eq!(before, after);
    }
}
