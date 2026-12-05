//! The vscode-workspace integration: `<project>.code-workspace`.
//!
//! The file is committed, so it is a function of committed inputs only: the
//! project's name and its `rwv.toml`. rwv owns `folders[0]` (the weave root),
//! the seeded `git.*` defaults, and the `settings.files.exclude` keys its
//! configuration derives; nothing it writes depends on what else the weave
//! holds, so another project, a sibling repo or a workweave never changes it.

use crate::integration::{Integration, IntegrationContext, Issue, OwnedPath, SurfacedFile};
use crate::integrations::merge::{
    drift_issues, holds_owned_region, keypath, missing_issue, write_parseable, JsonDoc, JsonMarker,
    ManagedDoc, Remedy, RwvGeneratedMarker,
};
use anyhow::Context;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

/// Sub-key within the `rwv.generated` object (`RwvGeneratedMarker::KEY`)
/// that records which `settings.files.exclude` keys were set by rwv on the
/// last activation.
///
/// On the next activation this list is read back, those keys are removed, and
/// the new rwv-derived set is inserted — implementing "set-subtract old owned
/// set, union new" without any heuristic pattern matching.
const MARKER_EXCLUDES_KEY: &str = "files.exclude";

/// The exclude key `hide-dotfiles` derives.
const DOTFILES_SENTINEL: &str = ".*";

/// The `settings` values rwv seeds on a fresh workspace and never overwrites.
///
/// A file holding nothing but these at their seeded values carries no user
/// choice, so it does not keep the file alive through `deactivate`.
fn seeded_settings() -> [(&'static str, serde_json::Value); 2] {
    [
        (
            "git.autoRepositoryDetection",
            serde_json::Value::String("subFolders".to_string()),
        ),
        (
            "git.repositoryScanMaxDepth",
            serde_json::Value::Number(3.into()),
        ),
    ]
}

/// Per-integration settings for the vscode-workspace integration.
///
/// Deserialized from the `integrations.vscode-workspace:` block in `rwv.toml`.
#[derive(serde::Deserialize, Default)]
struct VscodeConfig {
    /// Whether to hide dotfiles (paths starting with `.`) in the VS Code
    /// file explorer. Defaults to `true`.
    #[serde(default = "default_true", rename = "hide-dotfiles")]
    hide_dotfiles: bool,
}

fn default_true() -> bool {
    true
}

/// The `settings.files.exclude` keys rwv owns: a function of the integration's
/// settings alone, consumed by both `activate` (which writes them) and
/// `verify` (which compares against them).
fn expected_generated_set(cfg: &VscodeConfig) -> BTreeMap<String, bool> {
    let mut keys = BTreeMap::new();
    if cfg.hide_dotfiles {
        keys.insert(DOTFILES_SENTINEL.to_string(), true);
    }
    keys
}

/// Read back the list of `files.exclude` keys that rwv set on the last
/// activation, recorded in `obj["rwv.generated"]["files.exclude"]`.
///
/// Returns an empty set if the file is fresh or has no stored list.
fn read_prev_rwv_excludes(obj: &serde_json::Map<String, serde_json::Value>) -> HashSet<String> {
    match obj.get(RwvGeneratedMarker::KEY) {
        Some(serde_json::Value::Object(m)) => {
            if let Some(serde_json::Value::Array(arr)) = m.get(MARKER_EXCLUDES_KEY) {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            } else {
                HashSet::new()
            }
        }
        _ => HashSet::new(),
    }
}

/// The `.code-workspace` file for a project, named by its one-segment
/// rendering: `Display` on the project spells its `/` and would name a path.
fn workspace_file_name(project: &crate::naming::FlatProjectName) -> String {
    format!("{project}.code-workspace")
}

/// Merge the `settings.files.exclude` map for a vscode .code-workspace file.
///
/// rwv owns only the exclude keys its settings derive. User-added keys survive
/// unchanged across re-activations.
///
/// To avoid false-positive pattern matching, the previously-owned exclude
/// keys are read back from the marker object (`rwv.generated.files.exclude`)
/// and subtracted before the new set is inserted.
///
/// Returns the merged map as a `serde_json::Map` ready for insertion as
/// `settings.files.exclude`.
fn merge_files_exclude(
    existing_obj: &serde_json::Map<String, serde_json::Value>,
    new_rwv_keys: &BTreeMap<String, bool>,
    prev_rwv_keys: &HashSet<String>,
) -> serde_json::Map<String, serde_json::Value> {
    // Collect user-added keys from the existing map: all keys that were NOT
    // in the previously-owned set.  A key in `prev_rwv_keys` is one rwv set
    // last time; removing it now lets stale entries disappear.
    let mut merged: BTreeMap<String, serde_json::Value> = BTreeMap::new();

    if let Some(serde_json::Value::Object(settings)) = existing_obj.get("settings") {
        if let Some(serde_json::Value::Object(fe)) = settings.get("files.exclude") {
            for (k, v) in fe {
                if !prev_rwv_keys.contains(k.as_str()) {
                    // User-added key (or an rwv key from a very old version
                    // that wasn't recorded): carry it forward.
                    merged.insert(k.clone(), v.clone());
                }
                // Keys in prev_rwv_keys are intentionally dropped here; they
                // will be re-added from new_rwv_keys if still applicable.
            }
        }
    }

    // Insert/update rwv-derived keys.
    for (k, v) in new_rwv_keys {
        merged.insert(k.clone(), serde_json::Value::Bool(*v));
    }

    merged.into_iter().collect()
}

/// Merge the `folders` array for a vscode .code-workspace file.
///
/// `folders` is a JSON array of objects, not a map — the generic `OwnedValue`
/// helper handles maps, not object-arrays. This function implements the
/// vscode-specific merge rule:
///
/// - The rwv-owned primary folder is `{"path": ".", "name": "<project> (primary)"}`.
///   It is placed at element 0.  Any existing folder with `"path": "."` is
///   replaced (rwv owns the `.` slot).
/// - All other folder objects (where `"path" != "."`) are user-added and are
///   preserved in their original relative order after element 0.
///
/// rwv generates exactly **one** entry here, derived from the project name
/// alone; every other entry is carried through verbatim.
///
/// Returns a `serde_json::Value::Array`.
fn merge_folders(
    existing_obj: &serde_json::Map<String, serde_json::Value>,
    project_name: &crate::manifest::ProjectName,
) -> serde_json::Value {
    let primary_name = format!("{} (primary)", project_name);
    let primary = serde_json::json!({ "path": ".", "name": primary_name });

    // Collect user-added folders: entries from the existing array whose "path"
    // is not "." (the rwv-owned primary slot).
    let mut user_folders: Vec<serde_json::Value> = Vec::new();
    if let Some(serde_json::Value::Array(existing)) = existing_obj.get("folders") {
        for folder in existing {
            let path = folder.get("path").and_then(|v| v.as_str()).unwrap_or("");
            if path != "." {
                user_folders.push(folder.clone());
            }
        }
    }

    // Merged array: primary at [0], then user-added folders in their original order.
    let mut folders = vec![primary];
    folders.extend(user_folders);
    serde_json::Value::Array(folders)
}

/// Is rwv's owned region present in this document?
///
/// `folders` is where rwv writes the primary entry, so its presence is what
/// makes an unmarked file user-held — the probe `activate` defers on, and the
/// key `verify` resolves the pen from.
fn owned_region_present(obj: &serde_json::Map<String, serde_json::Value>) -> bool {
    obj.contains_key("folders")
}

/// Drop the rwv-owned primary entry (`"path": "."`) from the `folders` array,
/// keeping every user-added entry. Removes the key when nothing is left.
fn remove_primary_folder(obj: &mut serde_json::Map<String, serde_json::Value>) {
    let Some(serde_json::Value::Array(folders)) = obj.get_mut("folders") else {
        return;
    };
    folders.retain(|f| f.get("path").and_then(|v| v.as_str()) != Some("."));
    if folders.is_empty() {
        obj.remove("folders");
    }
}

/// Does anything the user authored remain in a stripped document?
///
/// A `settings` map holding only rwv's seeded values at their seeded values is
/// rwv's own leftover; a changed value is a choice and keeps the file.
fn only_seeded_settings_remain(obj: &serde_json::Map<String, serde_json::Value>) -> bool {
    if obj.is_empty() {
        return true;
    }
    let Some(serde_json::Value::Object(settings)) = obj.get("settings") else {
        return false;
    };
    obj.len() == 1
        && settings
            .iter()
            .all(|(k, v)| seeded_settings().iter().any(|(sk, sv)| sk == k && sv == v))
}

/// Strip rwv's managed region from one `.code-workspace` file.
///
/// That region is not a flat key list: rwv owns the `folders` entry whose path
/// is `"."` and the `files.exclude` keys the marker records — not the array or
/// the map holding them. Everything else, including user-added exclude keys
/// and folder entries, survives. Without the marker the user holds the pen and
/// the file is left alone; a marker predating the recorded exclude list leaves
/// the excludes in place rather than guessing which were rwv's.
fn strip_workspace_file(path: &Path) -> anyhow::Result<()> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut doc = JsonDoc::<RwvGeneratedMarker>::parse(&text)
        .with_context(|| format!("parsing {}", path.display()))?;

    if !doc.has_marker(&[]) {
        return Ok(());
    }

    for key in read_prev_rwv_excludes(doc.root()) {
        doc.remove_owned(&keypath(["settings", "files.exclude", &key]));
    }
    remove_primary_folder(doc.root_mut());
    doc.remove_marker(&[]);

    if only_seeded_settings_remain(doc.root()) {
        std::fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
    } else {
        let stripped = doc.serialize()?;
        write_parseable::<JsonDoc<RwvGeneratedMarker>>(path, &stripped)?;
    }
    Ok(())
}

pub struct VscodeWorkspace;

impl Integration for VscodeWorkspace {
    fn name(&self) -> &str {
        "vscode-workspace"
    }

    fn settings_schema(&self) -> crate::integration::SettingsSchema {
        crate::integration::SettingsSchema::of::<VscodeConfig>()
    }

    fn default_enabled(&self) -> bool {
        true
    }

    fn activate(&self, ctx: &IntegrationContext) -> anyhow::Result<Vec<Issue>> {
        let cfg: VscodeConfig = match ctx.settings_or_issue(self.name()) {
            Ok(cfg) => cfg,
            Err(issue) => return Ok(vec![issue]),
        };
        let filename = workspace_file_name(&ctx.project().flat());
        let filepath = ctx.output_dir().join(&filename);

        // Parse the existing file, bailing loudly on malformed content (fix #4).
        // An empty or missing file starts as an empty document.
        let mut doc = if filepath.exists() {
            let content = std::fs::read_to_string(&filepath)
                .with_context(|| format!("reading {}", filepath.display()))?;
            JsonDoc::<RwvGeneratedMarker>::parse(&content).with_context(|| {
                format!(
                    "malformed JSON in {}: fix or delete the file and re-run `rwv activate`",
                    filepath.display()
                )
            })?
        } else {
            JsonDoc::empty()
        };

        // The user holds the pen on an unmarked file that already has the
        // owned region: leave it byte-for-byte alone and let verify() report
        // it. The marker is one top-level key spanning the whole managed
        // region, so ownership cannot be split per key — authoring any part of
        // an unmarked file would stamp the marker and hand rwv the rest on the
        // next run.
        if !doc.has_marker(&[]) && owned_region_present(doc.root()) {
            return Ok(Vec::new());
        }

        let obj = doc.root_mut();

        let prev_rwv_excludes = read_prev_rwv_excludes(obj);

        // Merge the `folders` array (fix #2): primary at [0], user folders
        // preserved in their original order.
        let folders_value = merge_folders(obj, ctx.project());
        obj.insert("folders".to_string(), folders_value);

        let rwv_exclude_keys = expected_generated_set(&cfg);

        // Compute the merged files.exclude map before mutating `obj` (Rust
        // borrow rules: shared borrow for read, then exclusive for write).
        let merged_exclude = merge_files_exclude(obj, &rwv_exclude_keys, &prev_rwv_excludes);

        // Update the `rwv.generated` marker to record the new owned exclude
        // key list.  This enables accurate stale-key removal on the next run.
        let rwv_excludes_list: Vec<serde_json::Value> = rwv_exclude_keys
            .keys()
            .map(|k| serde_json::Value::String(k.clone()))
            .collect();
        obj.insert(
            RwvGeneratedMarker::KEY.to_string(),
            serde_json::json!({ "managed": true, MARKER_EXCLUDES_KEY: rwv_excludes_list }),
        );

        // Merge settings: DefaultOnly for git.* keys (write only when absent
        // so user-changed values survive re-activate); per-key merge for
        // files.exclude (fix #1).
        let settings = obj
            .entry("settings".to_string())
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
        if let Some(settings_map) = settings.as_object_mut() {
            // DefaultOnly: seed sensible git defaults at greenfield but never
            // overwrite a value the user has explicitly set.
            for (key, value) in seeded_settings() {
                if !settings_map.contains_key(key) {
                    settings_map.insert(key.to_string(), value);
                }
            }
            settings_map.insert(
                "files.exclude".to_string(),
                serde_json::Value::Object(merged_exclude),
            );
        }

        let content = doc.serialize()?;
        write_parseable::<JsonDoc<RwvGeneratedMarker>>(&filepath, &content)?;
        Ok(Vec::new())
    }

    fn deactivate(&self, root: &Path) -> anyhow::Result<()> {
        if let Ok(entries) = std::fs::read_dir(root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("code-workspace") {
                    continue;
                }
                strip_workspace_file(&path)?;
            }
        }
        Ok(())
    }

    fn check(&self, ctx: &IntegrationContext) -> anyhow::Result<Vec<Issue>> {
        match ctx.settings_or_issue::<VscodeConfig>(self.name()) {
            Ok(_) => Ok(Vec::new()),
            Err(issue) => Ok(vec![issue]),
        }
    }

    /// Content-correct check (Axis-2) for `<project>.code-workspace`.
    ///
    /// States mirrored from cargo-workspace:
    ///
    /// - **MISSING** (`safe_to_fix=true`): file absent.
    /// - **Parse-error** (Error): malformed JSON — bail, can't assess drift.
    /// - **USER-HELD** (`safe_to_fix=false`): `folders` present but NO
    ///   `rwv.generated` marker — user authored the workspace file; don't
    ///   auto-clobber. `activate` defers on the same condition.
    /// - **DRIFT** (`safe_to_fix=true`): marker present but the owned content —
    ///   `folders[0]` (the rwv primary folder entry) and the generated
    ///   `settings.files.exclude` keys — doesn't match what a regeneration in
    ///   a regeneration would write.
    /// - **CLEAN**: marker present and both halves match.
    ///
    /// The exclude half is checked through the same `expected_generated_set`
    /// that `activate` writes from, so the two agree by construction.
    fn verify(&self, ctx: &IntegrationContext) -> anyhow::Result<Vec<Issue>> {
        // Ahead of the MISSING arm: verify's whole question is what `activate`
        // would write, and settings that do not parse leave that unanswerable.
        // Reporting the file absent would name a state whose repair is blocked
        // by a cause this hook has already established and would not print.
        let cfg: VscodeConfig = match ctx.settings_or_issue(self.name()) {
            Ok(cfg) => cfg,
            Err(issue) => return Ok(vec![issue]),
        };
        let filename = workspace_file_name(&ctx.project().flat());
        let filepath = ctx.output_dir().join(&filename);

        // ── MISSING ────────────────────────────────────────────────────────
        if !filepath.exists() {
            return Ok(vec![missing_issue(
                ctx.workspace_root(),
                self.name(),
                &filepath,
            )]);
        }

        let text = std::fs::read_to_string(&filepath)
            .with_context(|| format!("reading {} for verify", filepath.display()))?;
        let doc = JsonDoc::<RwvGeneratedMarker>::parse(&text)
            .with_context(|| format!("parsing {} for verify", filepath.display()))?;

        // USER-HELD is `folders` present without the marker — the same pair
        // `activate` defers on, so doctor never calls a file user-held that the
        // next intent verb would take over.
        //
        // DRIFT compares two things through the one shared array-compare: the
        // `folders[0]` primary entry (NOT an array of members like the other
        // five — we serialize the tuple to a single deterministic string so the
        // compare reduces to "primary matches?") and the generated exclude
        // keys. The two halves are tagged so a folder string can never alias an
        // exclude key.
        let on_disk_primary = doc
            .root()
            .get("folders")
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.first())
            .map(|f| {
                (
                    f.get("path").and_then(|v| v.as_str()).map(str::to_string),
                    f.get("name").and_then(|v| v.as_str()).map(str::to_string),
                )
            });
        let expected_primary = Some((
            Some(".".to_string()),
            Some(format!("{} (primary)", ctx.project().as_str())),
        ));

        // The generated exclude region as it stands: the keys the marker claims
        // rwv owns AND that are still in the map. A key the marker records but
        // the map has lost is drift too — the next regeneration puts it back.
        let prev_rwv_excludes = read_prev_rwv_excludes(doc.root());
        let live_excludes = doc
            .root()
            .get("settings")
            .and_then(|v| v.as_object())
            .and_then(|s| s.get("files.exclude"))
            .and_then(|v| v.as_object());
        let expected_excludes = expected_generated_set(&cfg);

        let mut on_disk = vec![format!("folders[0]={on_disk_primary:?}")];
        on_disk.extend(
            prev_rwv_excludes
                .iter()
                .filter(|k| live_excludes.is_some_and(|m| m.contains_key(k.as_str())))
                .map(|k| format!("exclude={k}")),
        );

        let mut expected = vec![format!("folders[0]={expected_primary:?}")];
        expected.extend(expected_excludes.keys().map(|k| format!("exclude={k}")));

        Ok(drift_issues(
            ctx.workspace_root(),
            self.name(),
            &filepath,
            doc.pen(&[], &keypath(["folders"]), Some(&on_disk)),
            &expected,
            Remedy {
                user_held: "Cut over manually or add the rwv.generated marker",
                drift: "on-disk folders[0] (primary entry) or generated files.exclude keys \
                        differ from expected.",
            },
        ))
    }

    /// No fully-owned files — the `.code-workspace` file itself is hybrid
    /// (see `managed_files`), never gitignore-eligible or whole-deletable.
    /// The project's `.code-workspace`, when it carries the `rwv.generated`
    /// marker `strip_workspace_file` keys on.
    fn owned_paths_on_disk(&self, ctx: &IntegrationContext) -> Vec<OwnedPath> {
        let name = workspace_file_name(&ctx.project().flat());
        if holds_owned_region::<JsonDoc<RwvGeneratedMarker>>(&ctx.output_dir().join(&name), &[]) {
            vec![OwnedPath::MarkedRegion(name)]
        } else {
            vec![]
        }
    }

    fn generated_files(&self, _ctx: &IntegrationContext) -> Vec<SurfacedFile> {
        vec![]
    }

    /// `<project>.code-workspace` is **hybrid**: rwv owns the `rwv.generated`-
    /// marked `folders[0]` entry and derived `settings.files.exclude` keys
    /// inside a file that also carries the user's own folders and settings.
    /// It MUST NOT appear in `generated_files()` — that would mark it
    /// gitignore-eligible and whole-deletable.
    fn managed_files(&self, ctx: &IntegrationContext) -> Vec<SurfacedFile> {
        vec![SurfacedFile::written_at_source(workspace_file_name(
            &ctx.project().flat(),
        ))]
    }
}

// ===========================================================================
// Unit tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integration::{IntegrationContextBase, IssueKind};
    use crate::manifest::{IntegrationConfig, Manifest, ProjectName};
    use crate::workspace::WorkspaceSession;

    /// Regression for the managed/generated split: the `.code-workspace`
    /// file is hybrid (rwv owns the `rwv.generated`-marked region inside a
    /// user-authored file) — it must never appear in `generated_files()`,
    /// or a consumer treating that list as gitignore-eligible / whole-
    /// deletable would silently discard the user's own folders and settings.
    #[test]
    fn managed_files_carries_the_hybrid_workspace_file_not_generated_files() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let manifest = Manifest::from_toml_str("[repositories]\n").unwrap();
        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::default();
        let cache = std::collections::HashMap::new();
        std::fs::create_dir_all(root.join("projects/test-project")).unwrap();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &manifest);

        let integration = VscodeWorkspace;
        assert!(
            integration.generated_files(&ctx).is_empty(),
            "the .code-workspace file must not be gitignore/whole-delete eligible"
        );
        assert_eq!(
            integration.managed_files(&ctx),
            vec![SurfacedFile::written_at_source(
                "test-project.code-workspace"
            )]
        );
    }

    #[test]
    fn check_reports_a_hide_dotfiles_that_is_not_a_boolean_rather_than_a_missing_file() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let manifest = Manifest::from_toml_str("[repositories]\n").unwrap();
        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::from_toml("hide-dotfiles = 7");
        let cache = std::collections::HashMap::new();
        std::fs::create_dir_all(root.join("projects/test-project")).unwrap();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &manifest);

        let issues = VscodeWorkspace.check(&ctx).unwrap();

        let [issue] = issues.as_slice() else {
            panic!("expected one finding, got {issues:?}");
        };
        assert_eq!(issue.kind, IssueKind::MalformedSettings);
        assert!(
            issue.message.to_string().contains("hide-dotfiles"),
            "the finding names the key: {}",
            issue.message
        );
    }

    #[test]
    fn read_prev_rwv_excludes_a_bare_true_has_no_list() {
        let mut obj = serde_json::Map::new();
        obj.insert(
            RwvGeneratedMarker::KEY.to_string(),
            serde_json::Value::Bool(true),
        );
        let prev = read_prev_rwv_excludes(&obj);
        assert!(prev.is_empty(), "a bare true marker stores no excludes");
    }

    #[test]
    fn read_prev_rwv_excludes_object_form() {
        // New marker shape: `"rwv.generated": {"managed": true, "files.exclude": [...]}`
        let mut obj = serde_json::Map::new();
        obj.insert(
            RwvGeneratedMarker::KEY.to_string(),
            serde_json::json!({ "managed": true, "files.exclude": [".*", "github/acme"] }),
        );
        let prev = read_prev_rwv_excludes(&obj);
        assert!(prev.contains(".*"));
        assert!(prev.contains("github/acme"));
        assert_eq!(prev.len(), 2);
    }

    #[test]
    fn merge_files_exclude_preserves_user_keys_removes_stale() {
        // Existing file has: rwv-owned ".*" + "github/acme" (stale) and
        // user-added "**/target" + "dist".  New run sets ".*" + "github/chatly/api".
        let mut settings_map = serde_json::Map::new();
        settings_map.insert(
            "files.exclude".to_string(),
            serde_json::json!({
                ".*": true,
                "github/acme": true,
                "**/target": true,
                "dist": true
            }),
        );
        let mut obj = serde_json::Map::new();
        obj.insert(
            "settings".to_string(),
            serde_json::Value::Object(settings_map),
        );
        // Mark what rwv owned last time.
        obj.insert(
            RwvGeneratedMarker::KEY.to_string(),
            serde_json::json!({ "managed": true, "files.exclude": [".*", "github/acme"] }),
        );

        let prev = read_prev_rwv_excludes(&obj);
        let mut new_keys = BTreeMap::new();
        new_keys.insert(".*".to_string(), true);
        new_keys.insert("github/chatly/api".to_string(), true);

        let merged = merge_files_exclude(&obj, &new_keys, &prev);
        let merged_v = serde_json::Value::Object(merged);

        // Stale rwv key removed.
        assert!(
            merged_v.get("github/acme").is_none(),
            "stale rwv key must be removed"
        );
        // New rwv key added.
        assert_eq!(merged_v[".*"], serde_json::Value::Bool(true));
        assert_eq!(merged_v["github/chatly/api"], serde_json::Value::Bool(true));
        // User keys preserved.
        assert_eq!(merged_v["**/target"], serde_json::Value::Bool(true));
        assert_eq!(merged_v["dist"], serde_json::Value::Bool(true));
    }
}
