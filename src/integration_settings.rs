//! `rwv integration set-enabled` and `rwv integration set` — change one key of
//! an `[integrations.<name>]` table in this workspace's manifest, and settle
//! what the change reaches.

use crate::activate::ActivateOptions;
use crate::add_remove::{find_project, settle_manifest};
use crate::manifest::{Enablement, Manifest};
use crate::refusal::RefusalKind;
use crate::workspace::WorkspaceContext;
use anyhow::Context;
use std::collections::BTreeSet;

/// Commit `apply` to the manifest as HEAD has it, with what the verb's
/// regeneration wrote and the files the change newly surfaces, and nothing
/// else the project repo holds uncommitted.
#[allow(clippy::too_many_arguments)]
fn commit_change(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    project: &crate::manifest::ProjectName,
    project_dir: &std::path::Path,
    before: &Manifest,
    made: Option<&BTreeSet<String>>,
    apply: impl Fn(&mut Manifest),
    message: String,
) -> anyhow::Result<()> {
    let on_disk = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME))?;
    let surfaced = |manifest| crate::activate::owned_paths(ctx.active_path(), project, manifest);
    let before = surfaced(before);
    let mut surfaced = surfaced(&on_disk);
    surfaced.retain(|path| !before.contains(path));
    let surfaced: Vec<String> = surfaced.into_iter().collect();
    crate::manifest_commit::commit(
        views,
        &crate::manifest_commit::MemberCommit {
            project,
            root: ctx.active_path(),
            project_dir,
            edit_manifest: Some(&apply),
            edit_lock: None,
            surfaced: &surfaced,
            made,
            message: &message,
            naming: crate::repin::Naming::Unnamed,
        },
    )?;
    Ok(())
}

/// Refuse a name or key no built-in integration takes, with the parser's own
/// message, which lists the accepted ones, and a value that is not TOML.
fn judge_setting(name: &str, key: &str, value: &toml::Value) -> anyhow::Result<()> {
    let mut table = toml::Table::new();
    table.insert(key.to_owned(), value.clone());
    let mut integrations = toml::Table::new();
    integrations.insert(name.to_owned(), toml::Value::Table(table));
    let mut root = toml::Table::new();
    root.insert(
        "repositories".to_owned(),
        toml::Value::Table(toml::Table::new()),
    );
    root.insert("integrations".to_owned(), toml::Value::Table(integrations));
    let text = toml::to_string(&root).context("failed to spell the setting")?;
    if let Err(e) = Manifest::from_toml_str(&text) {
        if let Some(unknown) = e.downcast_ref::<crate::manifest::UnknownManifestKeys>() {
            let refused: Vec<String> = unknown.keys.iter().map(refused_key).collect();
            crate::refuse!(
                RefusalKind::UnknownIntegrationSetting,
                "`[integrations.{name}] {key}`: {}",
                refused.join("; ")
            );
        }
        let said = format!("{e:#}");
        let reason = said.trim_end().lines().last().unwrap_or(&said);
        crate::refuse!(
            RefusalKind::UnknownIntegrationSetting,
            "`[integrations.{name}] {key}`: {reason}"
        );
    }
    Ok(())
}

fn refused_key(key: &crate::manifest::UnknownKey) -> String {
    let what = match key.place {
        crate::manifest::KeyPlace::Integrations => "integration",
        _ => "key",
    };
    let accepted = key
        .known()
        .iter()
        .map(|known| format!("`{known}`"))
        .collect::<Vec<_>>()
        .join(", ");
    let nearest = key
        .nearest()
        .map(|nearest| format!("; did you mean `{nearest}`?"))
        .unwrap_or_default();
    format!(
        "unknown {what} {}, expected one of {accepted}{nearest}",
        key.spelled()
    )
}

/// Execute `rwv integration set-enabled <name> <true|false>`.
///
/// Enabling authors the managed files the integration declares; disabling
/// strips what it authored. Either way the commit carries the files with the
/// setting. A value `rwv.toml` already holds is not
/// rewritten, but the generated files are regenerated, so a hand edit of the
/// key is finished by re-running this.
pub fn run_set_enabled(
    name: &str,
    enabled: bool,
    ctx: &WorkspaceContext,
    opts: ActivateOptions,
) -> anyhow::Result<()> {
    judge_setting(
        name,
        crate::manifest::IntegrationConfig::ENABLED_KEY,
        &toml::Value::Boolean(enabled),
    )?;
    let (project, project_dir) = find_project(ctx)?;
    let views = &crate::views::Views::new();
    crate::uncommitted::settle_project_drift(views, &project, &project_dir)?;
    let manifest_path = project_dir.join(Manifest::FILE_NAME);
    let mut manifest = Manifest::from_path(&manifest_path)
        .with_context(|| format!("failed to load manifest at {}", manifest_path.display()))?;
    if enabled {
        refuse_beside_an_enabled_rival(name, &manifest)?;
    }
    let was = manifest.integration_enablement(name);
    let before = manifest.clone();
    crate::manifest_commit::judge(views, &project_dir)?;
    let stated = if enabled {
        Enablement::On
    } else {
        Enablement::Off
    };
    let message =
        format!("integration set-enabled {name} {enabled}\n\n  - {name}: enabled {enabled}");
    let name_for_edit = name.to_owned();
    let apply = move |m: &mut Manifest| m.set_integration_enabled(&name_for_edit, enabled);
    if was == stated {
        let made = &settle_manifest(ctx, &project, None, opts)?;
        commit_change(
            views,
            ctx,
            &project,
            &project_dir,
            &before,
            Some(made),
            apply,
            message,
        )?;
        eprintln!("[integrations.{name}] already has enabled = {enabled}; nothing to change");
    } else {
        manifest.set_integration_enabled(name, enabled);
        let landed = settle_manifest(ctx, &project, Some(&manifest), opts).and_then(|mut made| {
            if !enabled {
                made.extend(crate::activate::strip_disabled(
                    ctx.active_path(),
                    &project,
                )?);
            }
            Ok(made)
        });
        let committed = if landed.is_ok() {
            commit_change(
                views,
                ctx,
                &project,
                &project_dir,
                &before,
                landed.as_ref().ok(),
                apply,
                message,
            )
        } else {
            Ok(())
        };
        landed?;
        committed?;
        eprintln!("Set enabled = {enabled} for the integration {name}");
    }
    Ok(())
}

/// Execute `rwv integration swap <from> <to>`: turn the enabled `from` off and
/// its rival `to` on in one commit that carries each one's managed files.
pub fn run_swap(
    from: &str,
    to: &str,
    ctx: &WorkspaceContext,
    opts: ActivateOptions,
) -> anyhow::Result<()> {
    for name in [from, to] {
        judge_setting(
            name,
            crate::manifest::IntegrationConfig::ENABLED_KEY,
            &toml::Value::Boolean(true),
        )?;
    }
    let builtin = crate::integrations::builtin_integrations();
    let integrations: Vec<&dyn crate::integration::Integration> =
        builtin.iter().map(|b| b.as_ref()).collect();
    let find = |name: &str| integrations.iter().find(|i| i.name() == name).copied();
    let (Some(from_integration), Some(to_integration)) = (find(from), find(to)) else {
        crate::refuse!(
            RefusalKind::IntegrationSwapUnavailable,
            "`{from}` and `{to}` are not both built-in integrations"
        );
    };
    if !crate::integration_runner::are_rivals(from_integration, to_integration) {
        crate::refuse!(
            RefusalKind::IntegrationSwapUnavailable,
            "`{from}` and `{to}` are not rivals: `swap` replaces an integration by one that \
             drives the same members with a different tool. Turn one on or off by itself \
             with `rwv integration set-enabled <name> <true|false>`"
        );
    }
    let (project, project_dir) = find_project(ctx)?;
    let views = &crate::views::Views::new();
    crate::uncommitted::settle_project_drift(views, &project, &project_dir)?;
    let manifest_path = project_dir.join(Manifest::FILE_NAME);
    let mut manifest = Manifest::from_path(&manifest_path)
        .with_context(|| format!("failed to load manifest at {}", manifest_path.display()))?;
    let from_is_on =
        crate::integration_runner::enabled_rivals_of(to_integration, &integrations, &manifest)
            .iter()
            .any(|name| name == from);
    let to_is_on =
        crate::integration_runner::enabled_rivals_of(from_integration, &integrations, &manifest)
            .iter()
            .any(|name| name == to);
    if !from_is_on && !to_is_on {
        crate::refuse!(
            RefusalKind::IntegrationSwapUnavailable,
            "neither `{from}` nor `{to}` is enabled, so there is nothing to swap: turn \
             `{to}` on with `rwv integration set-enabled {to} true`"
        );
    }
    let before = manifest.clone();
    crate::manifest_commit::judge(views, &project_dir)?;
    let message = format!(
        "integration swap {from} {to}\n\n  - {from}: enabled false\n  - {to}: enabled true"
    );
    let (from_for_edit, to_for_edit) = (from.to_owned(), to.to_owned());
    let apply = move |m: &mut Manifest| {
        m.set_integration_enabled(&from_for_edit, false);
        m.set_integration_enabled(&to_for_edit, true);
    };
    if !from_is_on {
        let made = &settle_manifest(ctx, &project, None, opts)?;
        commit_change(
            views,
            ctx,
            &project,
            &project_dir,
            &before,
            Some(made),
            apply,
            message,
        )?;
        eprintln!("`{from}` is already off and `{to}` on; nothing to change");
        return Ok(());
    }
    apply(&mut manifest);
    let landed = settle_manifest(ctx, &project, Some(&manifest), opts).and_then(|mut made| {
        made.extend(crate::activate::strip_disabled(
            ctx.active_path(),
            &project,
        )?);
        Ok(made)
    });
    let committed = if landed.is_ok() {
        commit_change(
            views,
            ctx,
            &project,
            &project_dir,
            &before,
            landed.as_ref().ok(),
            apply,
            message,
        )
    } else {
        Ok(())
    };
    landed?;
    committed?;
    eprintln!("Swapped the integration {from} for {to}");
    Ok(())
}

/// Refuse to enable `name` while `manifest` enables one of its rivals.
fn refuse_beside_an_enabled_rival(name: &str, manifest: &Manifest) -> anyhow::Result<()> {
    let builtin = crate::integrations::builtin_integrations();
    let integrations: Vec<&dyn crate::integration::Integration> =
        builtin.iter().map(|b| b.as_ref()).collect();
    let Some(integration) = integrations.iter().find(|i| i.name() == name) else {
        return Ok(());
    };
    let rivals =
        crate::integration_runner::enabled_rivals_of(*integration, &integrations, manifest);
    let Some(rival) = rivals.first() else {
        return Ok(());
    };
    crate::refuse!(
        RefusalKind::RivalIntegrationsEnabled,
        "`{name}` cannot be enabled while `{rival}` is: they drive the same members \
         with different tools, each with its own lock and install. Swap one for the \
         other in one commit: `rwv integration swap {rival} {name}`"
    );
}

/// Execute `rwv integration set <name> <key> <value>`: `value` is a TOML value,
/// so a string is quoted.
pub fn run_set(
    name: &str,
    key: &str,
    value: Option<&str>,
    ctx: &WorkspaceContext,
    opts: ActivateOptions,
) -> anyhow::Result<()> {
    if key == crate::manifest::IntegrationConfig::ENABLED_KEY {
        crate::refuse!(
            RefusalKind::InapplicableFlag,
            "`enabled` is set by `rwv integration set-enabled {name} <true|false>`"
        );
    }
    let value = match value {
        Some(text) => {
            let parsed: toml::Table = match toml::from_str(&format!("v = {text}")) {
                Ok(table) => table,
                Err(_) => crate::refuse!(
                    RefusalKind::UnknownIntegrationSetting,
                    "`{text}` is not a TOML value; quote a string, as in '\"sccache\"', and \
                     write a list as '[\"a\", \"b\"]'"
                ),
            };
            let value = parsed
                .get("v")
                .cloned()
                .expect("the value was just spelled");
            judge_setting(name, key, &value)?;
            Some(value)
        }
        None => None,
    };
    let spelled = value
        .as_ref()
        .map_or_else(|| "unset".to_owned(), |value| format!("= {value}"));
    let (project, project_dir) = find_project(ctx)?;
    let views = &crate::views::Views::new();
    crate::uncommitted::settle_project_drift(views, &project, &project_dir)?;
    let manifest_path = project_dir.join(Manifest::FILE_NAME);
    let mut manifest = Manifest::from_path(&manifest_path)
        .with_context(|| format!("failed to load manifest at {}", manifest_path.display()))?;
    let held = manifest.integration_setting(name, key);
    let before = manifest.clone();
    crate::manifest_commit::judge(views, &project_dir)?;
    let (name_for_edit, key_for_edit, value_for_edit) =
        (name.to_owned(), key.to_owned(), value.clone());
    let apply = move |m: &mut Manifest| {
        m.set_integration_setting(&name_for_edit, &key_for_edit, value_for_edit.clone())
    };
    let message = format!("integration set {name} {key}\n\n  - {name}: {key} {spelled}");
    if held == value {
        let made = &settle_manifest(ctx, &project, None, opts)?;
        commit_change(
            views,
            ctx,
            &project,
            &project_dir,
            &before,
            Some(made),
            apply,
            message,
        )?;
        match &value {
            Some(value) => {
                eprintln!("[integrations.{name}] already has {key} = {value}; nothing to change")
            }
            None => eprintln!("[integrations.{name}] holds no {key}; nothing to change"),
        }
        return Ok(());
    }
    manifest.set_integration_setting(name, key, value.clone());
    let landed = settle_manifest(ctx, &project, Some(&manifest), opts);
    let committed = if landed.is_ok() {
        commit_change(
            views,
            ctx,
            &project,
            &project_dir,
            &before,
            landed.as_ref().ok(),
            apply,
            message,
        )
    } else {
        Ok(())
    };
    landed?;
    committed?;
    match &value {
        Some(value) => eprintln!("Set {key} = {value} for the integration {name}"),
        None => eprintln!("Removed {key} from the integration {name}, whose default now applies"),
    }
    Ok(())
}
