//! `rwv integration set-enabled` and `rwv integration set` — change one key of
//! an `[integrations.<name>]` table in this workspace's manifest, and settle
//! what the change reaches.

use crate::activate::ActivateOptions;
use crate::manifest::{Enablement, Manifest};
use crate::refusal::RefusalKind;
use crate::setter::{Declared, Edit};
use crate::workspace::WorkspaceContext;
use anyhow::Context;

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

/// What is said of a setting that comes `to` where the file and the commit have
/// `was`, each as a person writes it.
fn says(already: String, sets: String, to: &str, [file, committed]: [&str; 2]) -> String {
    match (file == to, committed == to) {
        (true, true) => already,
        (true, false) => format!("{sets}, as rwv.toml had it uncommitted"),
        (false, true) => format!("{sets}; your uncommitted {file} is replaced"),
        (false, false) => sets,
    }
}

/// `of` the manifest in the file and of the committed one, which is the same where
/// there is none.
fn in_both(declared: &Declared, of: impl Fn(&Manifest) -> String) -> [String; 2] {
    let committed = declared.committed.as_ref().unwrap_or(&declared.file);
    [of(&declared.file), of(committed)]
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
    let of = |manifest: &Manifest| {
        match manifest.integration_enablement(name) {
            Enablement::On => "enabled = true",
            Enablement::Off => "enabled = false",
            Enablement::Default => "removal of enabled",
        }
        .to_owned()
    };
    let typed = [name, &enabled.to_string()];
    let typed = ("integration set-enabled", typed.as_slice());
    crate::setter::set_with_tools(ctx, typed, opts, &|declared| {
        if enabled {
            refuse_beside_an_enabled_rival(name, &declared.file)?;
        }
        let [file, committed] = in_both(declared, of);
        let to = format!("enabled = {enabled}");
        Ok(Edit {
            makes: Box::new(move |manifest| manifest.set_integration_enabled(name, enabled)),
            message: format!(
                "integration set-enabled {name} {enabled}\n\n  - {name}: enabled {enabled}"
            ),
            says: says(
                format!("[integrations.{name}] already has {to}"),
                format!("Set {to} for the integration {name}"),
                &to,
                [&file, &committed],
            ),
            ..Edit::default()
        })
    })
    .map(drop)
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
    crate::setter::set_with_tools(ctx, ("integration swap", &[from, to]), opts, &|declared| {
        let is_on = |one| crate::integration::is_enabled_in(&declared.file, one);
        let from_is_on = is_on(from_integration);
        if !from_is_on && !is_on(to_integration) {
            crate::refuse!(
                RefusalKind::IntegrationSwapUnavailable,
                "neither `{from}` nor `{to}` is enabled, so there is nothing to swap: turn \
                 `{to}` on with `rwv integration set-enabled {to} true`"
            );
        }
        Ok(Edit {
            makes: Box::new(move |manifest| {
                manifest.set_integration_enabled(from, false);
                manifest.set_integration_enabled(to, true);
            }),
            message: format!(
                "integration swap {from} {to}\n\n  - {from}: enabled false\n  - {to}: enabled true"
            ),
            says: match from_is_on {
                true => format!("Swapped the integration {from} for {to}"),
                false => format!("`{from}` is already off and `{to}` on"),
            },
            ..Edit::default()
        })
    })
    .map(drop)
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
    let typed = value;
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
    let spelled = |value: &Option<toml::Value>| match value {
        Some(value) => format!("{key} = {value}"),
        None => format!("removal of {key}"),
    };
    let to = spelled(&value);
    let typed = [name, key, typed.unwrap_or("--unset")];
    crate::setter::set_with_tools(ctx, ("integration set", &typed), opts, &|declared| {
        let [file, committed] = in_both(declared, |manifest| {
            spelled(&manifest.integration_setting(name, key))
        });
        let (already, sets) = match &value {
            Some(_) => (
                format!("[integrations.{name}] already has {to}"),
                format!("Set {to} for the integration {name}"),
            ),
            None => (
                format!("[integrations.{name}] holds no {key}"),
                format!("Removed {key} from the integration {name}, whose default now applies"),
            ),
        };
        let makes = value.clone();
        Ok(Edit {
            makes: Box::new(move |manifest| {
                manifest.set_integration_setting(name, key, makes.clone())
            }),
            message: format!(
                "integration set {name} {key}\n\n  - {name}: {key} {}",
                match &value {
                    Some(value) => format!("= {value}"),
                    None => "unset".to_owned(),
                }
            ),
            says: says(already, sets, &to, [&file, &committed]),
            ..Edit::default()
        })
    })
    .map(drop)
}
