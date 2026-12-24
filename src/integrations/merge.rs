//! Shared merge helper for hybrid integrations.
//!
//! This module is the single home for the **hybrid file-ownership contract**
//! described in `docs/explanation/joints/file-ownership.md` (the joint doc).
//! It exists so the six hybrid integrations (cargo, uv, pnpm, go.work, npm,
//! vscode) share one implementation of:
//!
//! - the ownership marker (per-format placement, but uniform semantics);
//! - the marker-driven generate-vs-verify switch (rwv authors iff the key is
//!   marked or absent; if the user holds the pen, degrade to verify-and-warn);
//! - merge-activate (read-or-empty → set owned keys + marker → write);
//! - strip-deactivate (gate on marker → strip owned keys + marker → delete-if-
//!   -empty else write stripped).
//!
//! See the joint doc for the normative contract. This module is the
//! implementation; the per-integration ports consume it.
//!
//! # Per-format marker placement
//!
//! - **JSON** ([`JsonDoc`]): a top-level marker key whose value is an object
//!   like `{"managed": true}`. The marker key is parameterized by a
//!   [`JsonMarker`] type so that JSON-shaped integrations may pick different
//!   keys without sharing a top-level name. npm migrates to `x-repoweave`
//!   (the [`XRepoweaveMarker`] default), vscode keeps `rwv.generated` (the
//!   existing precedent, exposed as [`RwvGeneratedMarker`]).
//! - **TOML** ([`TomlDoc`]): a `# managed by rwv` *prefix decoration* on each
//!   owned key (position-independent — survives reordering). No top-level
//!   header is injected into user files.
//! - **YAML** ([`YamlDoc`]): a `# managed by repoweave` comment line above the
//!   managed block. Line-oriented; never round-trips through a full YAML
//!   parse-and-emit cycle (which discards comments and formatting).
//! - **go.work** ([`GoWorkDoc`]): a `// managed by repoweave` comment line
//!   above the `use (…)` block. Custom line-region editor; preserves
//!   `replace`/`toolchain`/`godebug` byte-for-byte.
//!
//! # Key paths
//!
//! Owned keys are addressed as path segments ([`KeyPath`] = `Vec<String>`),
//! not dotted strings. This is so a literal-dot key (e.g. vscode's
//! `settings."files.exclude"`) is unambiguous: `["settings", "files.exclude"]`
//! is two segments, the second being the literal key `files.exclude`.
//!
//! # `OwnedValue` shape
//!
//! Deliberately minimal — only the value shapes the six hybrid integrations
//! actually need. [`OwnedValue::Object`] is for sub-key ownership (e.g. npm's
//! `workspaces.packages` while preserving `workspaces.nohoist`): when set
//! through `set_owned`, it merges into the existing map rather than replacing
//! the whole value. Leaf variants (`Bool`, `String`, `Array`) replace.

use crate::file_plan::Draft;
use crate::integration::{Issue, IssueKind, IssueSource, Severity};
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::path::Path;

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// A path to a managed key as a sequence of map segments.
///
/// Each segment is one map-key indirection. Dots inside a segment are literal
/// characters, not a separator — `KeyPath::from(["settings", "files.exclude"])`
/// addresses `obj["settings"]["files.exclude"]`, not
/// `obj["settings"]["files"]["exclude"]`.
pub type KeyPath = Vec<String>;

/// Convenience constructor for a [`KeyPath`] from a slice of borrowed strs.
pub fn keypath<I, S>(segments: I) -> KeyPath
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    segments.into_iter().map(Into::into).collect()
}

/// The ownership category for a managed key.
///
/// Controls how `merge_activate` and `strip_deactivate` treat the key:
///
/// - **`Author`**: rwv fully owns this key. `merge_activate` always writes
///   the value (overwriting whatever is on disk when the marker is present).
///   `strip_deactivate` removes this key. This is the "classic" ownership
///   category — the only one that existed before the richer categories below.
///
/// - **`DefaultOnly`**: rwv provides a default value but never overwrites once
///   the key is present. `merge_activate` sets the key only when it is absent
///   from the document (including on a fresh / empty file). If the key is
///   already present — whether or not it carries the rwv marker — the existing
///   value is preserved. `strip_deactivate` does **not** remove this key (it
///   is user-adjustable; stripping it would silently discard a choice the user
///   may have made). `verify()` treats `DefaultOnly` drift as CLEAN.
///
/// A `DefaultOnly` key that is *incompatible* with what the members require is
/// still CLEAN here — that is a separate, coexisting fact carried by
/// [`crate::integration::MemberIncompatibility`], not a reinterpretation of
/// this rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ownership {
    /// rwv always writes and always strips this key.
    Author,
    /// rwv writes this key only when absent; never overwrites or strips it.
    DefaultOnly,
}

/// The cross-format owned-value type.
///
/// Only the shapes the hybrid integrations use are represented; this
/// is intentional, not a TODO. The `Object` variant merges into existing
/// content (sub-key ownership); leaf variants replace.
#[derive(Debug, Clone, PartialEq)]
pub enum OwnedValue {
    /// A boolean leaf. Replaces any existing value at the path.
    Bool(bool),
    /// A string leaf. Replaces any existing value at the path.
    String(String),
    /// A sorted array of strings (the helper does not sort — the caller is
    /// expected to pass already-sorted values for determinism). Replaces.
    Array(Vec<String>),
    /// A nested object whose sub-keys are individually owned. When set through
    /// `set_owned`, **merges** into the existing map at the path: sub-keys
    /// listed here are set; sub-keys not listed are preserved. The map itself
    /// is created if absent. This is how npm owns `workspaces.packages`
    /// without clobbering `workspaces.nohoist`.
    Object(BTreeMap<String, OwnedValue>),
    /// A TOML inline table `{ key = val, ... }`. Unlike `Object` (which
    /// produces a `[table]` section header in TOML), this produces a
    /// `key = { ... }` inline-table value. Used by uv's
    /// `[tool.uv.sources]` entries which **must** be inline tables
    /// (`server = { workspace = true }`) — a `[tool.uv.sources.server]`
    /// section header is not accepted by uv.
    ///
    /// For JSON/YAML/go.work this is equivalent to `Object` — the distinction
    /// is TOML-specific.
    InlineObject(BTreeMap<String, OwnedValue>),
}

impl OwnedValue {
    /// A convenience constructor for a sorted-string array. Sorts and
    /// deduplicates in place.
    pub fn sorted_array<I, S>(items: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut v: Vec<String> = items.into_iter().map(Into::into).collect();
        v.sort();
        v.dedup();
        OwnedValue::Array(v)
    }
}

/// The result of [`merge_activate`].
///
/// `authored` lists the owned keys this run wrote (the marker is present or
/// the key was absent — rwv held the pen). `deferred` lists the owned keys
/// this run skipped because the file held them without the marker (the user
/// took the pen — generate-vs-verify switch flipped to verify). The caller
/// emits `Severity::Warning` issues for each deferred key.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MergeResult {
    pub authored: Vec<KeyPath>,
    pub deferred: Vec<KeyPath>,
}

/// The result of [`strip_deactivate`].
///
/// Without this, a caller that needs to know whether the strip actually
/// happened (e.g. to gate removing a co-requisite generated file, or a
/// second, differently-keyed strip pass) has no way to learn it from a bare
/// `Result<()>` except re-reading and re-parsing the file itself to redo the
/// `has_marker` check `strip_deactivate` already performed internally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripOutcome {
    /// The file did not exist. Nothing to strip.
    Absent,
    /// The file existed but carried no rwv marker on any of `owned_keys` —
    /// the user holds the pen. Left untouched.
    UserHeld,
    /// The marker was present; the owned keys and the marker were removed
    /// (and the file deleted, if that emptied it).
    Stripped,
}

// ---------------------------------------------------------------------------
// The trait
// ---------------------------------------------------------------------------

/// The format-generic managed-document trait.
///
/// Each format impl (JSON/TOML/YAML/go.work) wraps its native parsed
/// representation and implements these operations. The free functions
/// [`merge_activate`] and [`strip_deactivate`] are written against this trait,
/// so the delete-if-empty / strip-only-owned invariants live exactly once.
///
/// # Marker semantics
///
/// `has_marker` / `set_marker` / `remove_marker` take an `owned_keys` slice
/// because some formats (TOML) place the marker as a per-key decoration; the
/// trait does not commit to a single sentinel location. JSON ignores the
/// slice (the marker is a top-level key); YAML/go.work ignore most segments
/// (the marker is a fixed comment line near the managed block).
///
/// # Key presence
///
/// `key_present` is what powers the verify-and-warn switch: if a managed key
/// is on disk but the marker is absent, the user took the pen and rwv must
/// not author the key.
pub trait ManagedDoc: Sized {
    /// Parse the document text. Bails loudly if malformed — never silently
    /// zeroes a file rwv does not fully own.
    fn parse(text: &str) -> Result<Self>;

    /// Construct an empty document.
    fn empty() -> Self;

    /// Does the document carry the ownership marker for *any* of the given
    /// owned keys? `owned_keys` is the universe of keys this integration
    /// declares ownership over; for formats with a single global marker
    /// (JSON), the slice is ignored.
    fn has_marker(&self, owned_keys: &[KeyPath]) -> bool;

    /// Apply the marker. For per-key-decor formats (TOML), decorates each of
    /// the given owned keys.
    fn set_marker(&mut self, owned_keys: &[KeyPath]);

    /// Remove the marker. For per-key-decor formats (TOML), removes the
    /// decoration from each of the given owned keys.
    fn remove_marker(&mut self, owned_keys: &[KeyPath]);

    /// Is the given key path present in the document? Used to detect
    /// user-holds-the-pen (key present but marker absent → defer).
    fn key_present(&self, key: &KeyPath) -> bool;

    /// Who holds the pen over `key`: the operator's when it is on disk without
    /// the marker, rwv's otherwise. `owned_keys` is the universe
    /// [`Self::has_marker`] reads; `on_disk` is the owned content for
    /// [`Pen::Rwv`].
    fn pen<'a>(
        &self,
        owned_keys: &[KeyPath],
        key: &KeyPath,
        on_disk: Option<&'a [String]>,
    ) -> Pen<'a> {
        if !self.has_marker(owned_keys) && self.key_present(key) {
            Pen::User
        } else {
            Pen::Rwv { on_disk }
        }
    }

    /// Set an owned key. Leaf [`OwnedValue`] variants replace the value at
    /// the path; [`OwnedValue::Object`] merges into the existing map (sub-key
    /// ownership). Parent maps are created as needed.
    fn set_owned(&mut self, key: &KeyPath, value: &OwnedValue);

    /// Remove an owned key. Prunes now-empty parent maps. For an
    /// `OwnedValue::Object` ownership the caller must encode the sub-keys it
    /// owns; this method removes the whole path. (Sub-key strip — e.g. npm
    /// removing `workspaces.packages` while keeping `workspaces.nohoist` — is
    /// expressed by addressing the sub-key directly in `owned_keys` rather
    /// than the parent.)
    fn remove_owned(&mut self, key: &KeyPath);

    /// Is the document otherwise empty (after all owned keys and the marker
    /// have been removed)? Drives the delete-if-empty rule.
    fn is_empty(&self) -> bool;

    /// Serialize back to text.
    fn serialize(&self) -> Result<String>;
}

// ---------------------------------------------------------------------------
// Free functions: merge_activate and strip_deactivate
// ---------------------------------------------------------------------------

/// Activate the managed region of a hybrid file.
///
/// Semantics (the contract):
/// - If the file is missing, start from an empty document.
/// - Parse; bail loudly if malformed (never silently zero a user file).
/// - For each `(key, ownership, value)` in `owned`:
///   - **`Ownership::Author`**: if the marker is **absent** and any `Author`
///     key is **present** on disk, defer (the user holds the pen on the whole
///     file, since one marker covers it; verify-and-warn); otherwise set the
///     key (overwrite).
///   - **`Ownership::DefaultOnly`**: set the key only when it is **absent**
///     from the document. If the key is already present (regardless of the
///     marker), preserve the existing value — the user may have changed it
///     and that change is intentional. DefaultOnly keys are never deferred
///     and never reported in `MergeResult::authored`.
/// - If any `Author` key was authored, apply the marker on those keys.
/// - Write back through [`write_parseable`], which refuses output that does not
///   parse. (Direct write — atomic-write-then-rename is a framework concern;
///   this helper does not assume one is wired.)
///
/// Returns a [`MergeResult`] describing which `Author` keys were authored vs
/// deferred, so the caller can emit `Severity::Warning` issues for deferred
/// ones. `DefaultOnly` keys do not appear in either list.
pub fn merge_activate<D: ManagedDoc>(
    path: &Path,
    owned: &[(KeyPath, Ownership, OwnedValue)],
) -> Result<MergeResult> {
    let mut files = Draft::default();
    let result = draft_merge::<D>(&mut files, path, owned)?;
    files.write()?;
    Ok(result)
}

/// [`merge_activate`], drafted.
pub(crate) fn draft_merge<D: ManagedDoc>(
    files: &mut Draft,
    path: &Path,
    owned: &[(KeyPath, Ownership, OwnedValue)],
) -> Result<MergeResult> {
    let mut doc = if files.exists(path) {
        let text = files
            .read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))?;
        D::parse(&text).with_context(|| format!("parsing {}", path.display()))?
    } else {
        D::empty()
    };

    // Only Author keys participate in the marker-present check and the
    // authored/deferred accounting.
    let author_key_paths: Vec<KeyPath> = owned
        .iter()
        .filter(|(_, o, _)| *o == Ownership::Author)
        .map(|(k, _, _)| k.clone())
        .collect();
    let user_holds_the_pen =
        !doc.has_marker(&author_key_paths) && author_key_paths.iter().any(|k| doc.key_present(k));

    let mut result = MergeResult::default();
    for (key, ownership, value) in owned {
        match ownership {
            Ownership::Author => {
                if user_holds_the_pen {
                    // User holds the pen — degrade to verify-and-warn.
                    result.deferred.push(key.clone());
                    continue;
                }
                doc.set_owned(key, value);
                result.authored.push(key.clone());
            }
            Ownership::DefaultOnly => {
                // Write only when the key is absent. Never overwrite.
                if !doc.key_present(key) {
                    doc.set_owned(key, value);
                }
                // DefaultOnly keys are not reported in authored or deferred.
            }
        }
    }

    if !result.authored.is_empty() {
        doc.set_marker(&result.authored);
    }

    draft_parseable::<D>(files, path, &doc.serialize()?)?;
    Ok(result)
}

/// Write `text` to `path` only when it parses back as `D`; otherwise refuse and
/// leave the file as it was.
///
/// A document's serializer can emit what its own parser rejects, and a managed
/// file rwv cannot parse stops every verb that reads it — verify, the install
/// hooks, the next regeneration. Refusing here keeps the last good file in
/// place for all of them.
pub fn write_parseable<D: ManagedDoc>(path: &Path, text: &str) -> Result<()> {
    write_checked(path, text, |text| D::parse(text).map(drop))
}

/// [`write_parseable`], drafted.
pub(crate) fn draft_parseable<D: ManagedDoc>(
    files: &mut Draft,
    path: &Path,
    text: &str,
) -> Result<()> {
    refuse_unparseable(path, text, |text| D::parse(text).map(drop))?;
    files.put_text(path, text)
}

/// [`write_parseable`] for a file whose format no [`ManagedDoc`] models:
/// `parses` is that format's own reader. Every managed file an integration
/// writes goes through here.
pub fn write_checked(
    path: &Path,
    text: &str,
    parses: impl FnOnce(&str) -> Result<()>,
) -> Result<()> {
    refuse_unparseable(path, text, parses)?;
    write_unless_held(path, text)
}

fn refuse_unparseable(
    path: &Path,
    text: &str,
    parses: impl FnOnce(&str) -> Result<()>,
) -> Result<()> {
    if let Err(e) = parses(text) {
        return Err(crate::untokened!(
            IntegrationChannel,
            "refusing to write {}: the content generated for it does not parse ({e:#}); \
             the file is left as it was",
            path.display()
        ));
    }
    Ok(())
}

/// Write `text` to `path` unless the file already holds it in some line-ending
/// spelling.
///
/// A checkout under `core.autocrlf=true` holds CRLF where rwv generates LF.
/// Rewriting such a file with identical content changes its size, and git
/// reports a size change as a modification even when `git diff` is empty.
fn write_unless_held(path: &Path, text: &str) -> Result<()> {
    if std::fs::read(path).is_ok_and(|on_disk| holds_text(&on_disk, text)) {
        return Ok(());
    }
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

/// Whether `on_disk` is `text` in some line-ending spelling: the LF rwv
/// generates, or the CRLF a checkout under `core.autocrlf=true` holds.
pub fn holds_text(on_disk: &[u8], text: &str) -> bool {
    std::str::from_utf8(on_disk).is_ok_and(|held| held.replace("\r\n", "\n") == text)
}

/// Whether `path` carries rwv's ownership marker over `owned_keys` — the
/// evidence that rwv, and not the operator, wrote the region there.
///
/// The read-only half of [`strip_deactivate`]'s first decision, and the same
/// answer: `false` for a missing file, an unparseable one, and an unmarked one
/// alike. A caller acting on `true` is acting on rwv's own mark.
pub fn holds_owned_region<D: ManagedDoc>(path: &Path, owned_keys: &[KeyPath]) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| D::parse(&text).ok())
        .is_some_and(|doc| doc.has_marker(owned_keys))
}

/// Deactivate the managed region of a hybrid file.
///
/// Semantics:
/// - If the file is missing: nothing to strip; [`StripOutcome::Absent`].
/// - Parse; bail loudly if malformed.
/// - If the marker is **absent** (against any of `owned_keys`): the user
///   holds the pen — leave the file alone; [`StripOutcome::UserHeld`].
/// - Otherwise: remove each owned key, remove the marker, prune empty
///   parents. If the document is then empty: delete the file. Else: write
///   the stripped document back through [`write_parseable`] (without the
///   marker — the file becomes hand-owned). [`StripOutcome::Stripped`] either
///   way.
pub fn strip_deactivate<D: ManagedDoc>(
    path: &Path,
    owned_keys: &[KeyPath],
) -> Result<StripOutcome> {
    let mut files = Draft::default();
    let outcome = draft_strip::<D>(&mut files, path, owned_keys)?;
    files.write()?;
    Ok(outcome)
}

/// [`strip_deactivate`], drafted.
pub(crate) fn draft_strip<D: ManagedDoc>(
    files: &mut Draft,
    path: &Path,
    owned_keys: &[KeyPath],
) -> Result<StripOutcome> {
    if !files.exists(path) {
        return Ok(StripOutcome::Absent);
    }
    let text = files
        .read_to_string(path)
        .with_context(|| format!("reading {}", path.display()))?;
    let mut doc = D::parse(&text).with_context(|| format!("parsing {}", path.display()))?;

    if !doc.has_marker(owned_keys) {
        // User took the pen — never strip a hand-owned key.
        return Ok(StripOutcome::UserHeld);
    }

    for key in owned_keys {
        doc.remove_owned(key);
    }
    doc.remove_marker(owned_keys);

    if doc.is_empty() {
        files.remove_file(path)?;
    } else {
        draft_parseable::<D>(files, path, &doc.serialize()?)?;
    }
    Ok(StripOutcome::Stripped)
}

// ===========================================================================
// JsonDoc — serde_json::Value-backed implementation
// ===========================================================================

/// A type-level JSON marker policy. Each impl declares the top-level marker
/// key (e.g. `x-repoweave`, `rwv.generated`).
pub trait JsonMarker {
    /// The marker key name.
    const KEY: &'static str;
}

/// The default JSON marker key, used by npm-workspaces.
///
/// Lives at `obj["x-repoweave"] = {"managed": true}`. `x-` prefix per the
/// json-extensions convention; reserves a namespace that real npm fields
/// will not collide with.
pub struct XRepoweaveMarker;
impl JsonMarker for XRepoweaveMarker {
    const KEY: &'static str = "x-repoweave";
}

/// The JSON marker key vscode-workspace writes.
///
/// `rwv.generated` is the vscode precedent the joint doc names; changing the
/// key would orphan every committed `.code-workspace`.
pub struct RwvGeneratedMarker;
impl JsonMarker for RwvGeneratedMarker {
    const KEY: &'static str = "rwv.generated";
}

/// JSON-backed managed document.
///
/// Wraps `serde_json::Value` (specifically an Object). The marker key is
/// parameterized by `M: JsonMarker` so npm and vscode share one impl with
/// different marker keys.
///
/// **Marker value:** the marker is stored as the object `{"managed": true}`
/// on the marker key, both for npm's `XRepoweaveMarker` and vscode's
/// `RwvGeneratedMarker` (whose object additionally carries a `files.exclude`
/// sub-key). `has_marker` also accepts a bare boolean `true`: a
/// `.code-workspace` an older rwv wrote that shape into must still read as
/// marked.
///
/// **Preserve_order:** if the workspace crate is compiled with the
/// `preserve_order` feature on `serde_json`, the JsonDoc preserves insertion
/// order automatically (serde_json::Map becomes IndexMap). Without it the
/// Map is alphabetized. Enabling the feature is C4's concern (npm migration),
/// not this change's.
pub struct JsonDoc<M: JsonMarker = XRepoweaveMarker> {
    root: serde_json::Map<String, serde_json::Value>,
    _marker: PhantomData<M>,
}

impl<M: JsonMarker> JsonDoc<M> {
    /// The parsed object, for ownership rules a flat [`KeyPath`] list cannot
    /// express — an owned *element* of an array, or an owned key set the file
    /// records rather than the integration declaring it statically.
    pub fn root(&self) -> &serde_json::Map<String, serde_json::Value> {
        &self.root
    }

    /// Mutable counterpart of [`JsonDoc::root`].
    pub fn root_mut(&mut self) -> &mut serde_json::Map<String, serde_json::Value> {
        &mut self.root
    }

    fn marker_value() -> serde_json::Value {
        serde_json::json!({ "managed": true })
    }

    fn descend<'a>(
        root: &'a serde_json::Map<String, serde_json::Value>,
        key: &KeyPath,
    ) -> Option<&'a serde_json::Value> {
        let mut cur: &serde_json::Value = root.get(key.first()?)?;
        for seg in &key[1..] {
            cur = cur.as_object()?.get(seg)?;
        }
        Some(cur)
    }

    fn descend_mut<'a>(
        root: &'a mut serde_json::Map<String, serde_json::Value>,
        key: &KeyPath,
        create: bool,
    ) -> Option<&'a mut serde_json::Value> {
        if key.is_empty() {
            return None;
        }
        let first = &key[0];
        let entry = if create {
            root.entry(first.clone())
                .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()))
        } else {
            root.get_mut(first)?
        };
        let mut cur: &mut serde_json::Value = entry;
        for seg in &key[1..] {
            let next = if create {
                let map = match cur {
                    serde_json::Value::Object(m) => m,
                    other => {
                        // Replace non-object with an empty object — caller's
                        // `set_owned` semantics for nested paths.
                        *other = serde_json::Value::Object(serde_json::Map::new());
                        other.as_object_mut().unwrap()
                    }
                };
                map.entry(seg.clone())
                    .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()))
            } else {
                cur.as_object_mut()?.get_mut(seg)?
            };
            cur = next;
        }
        Some(cur)
    }

    fn owned_to_json(value: &OwnedValue) -> serde_json::Value {
        match value {
            OwnedValue::Bool(b) => serde_json::Value::Bool(*b),
            OwnedValue::String(s) => serde_json::Value::String(s.clone()),
            OwnedValue::Array(items) => serde_json::Value::Array(
                items
                    .iter()
                    .map(|s| serde_json::Value::String(s.clone()))
                    .collect(),
            ),
            OwnedValue::Object(map) | OwnedValue::InlineObject(map) => {
                // InlineObject is TOML-specific; in JSON it is identical to Object.
                let mut out = serde_json::Map::new();
                for (k, v) in map {
                    out.insert(k.clone(), Self::owned_to_json(v));
                }
                serde_json::Value::Object(out)
            }
        }
    }

    fn merge_into(target: &mut serde_json::Value, value: &OwnedValue) {
        match value {
            OwnedValue::Object(map) => {
                // Sub-key merge: ensure target is an object, then set each
                // sub-key. Foreign sub-keys survive.
                if !target.is_object() {
                    *target = serde_json::Value::Object(serde_json::Map::new());
                }
                let target_map = target.as_object_mut().unwrap();
                for (k, v) in map {
                    match v {
                        OwnedValue::Object(_) => {
                            // Recurse: ensure sub-map exists and merge.
                            let entry = target_map.entry(k.clone()).or_insert_with(|| {
                                serde_json::Value::Object(serde_json::Map::new())
                            });
                            Self::merge_into(entry, v);
                        }
                        leaf => {
                            target_map.insert(k.clone(), Self::owned_to_json(leaf));
                        }
                    }
                }
            }
            leaf => {
                *target = Self::owned_to_json(leaf);
            }
        }
    }

    /// Remove the leaf segment at `key`, then prune now-empty parent maps.
    fn remove_at(root: &mut serde_json::Map<String, serde_json::Value>, key: &KeyPath) {
        Self::remove_leaf(root, key);
        // Prune empty intermediate maps from leaf-parent upward.
        for prune_depth in (1..key.len()).rev() {
            let prefix: KeyPath = key[..prune_depth].to_vec();
            let should_remove = match Self::descend(root, &prefix) {
                Some(serde_json::Value::Object(m)) => m.is_empty(),
                _ => false,
            };
            if should_remove {
                Self::remove_leaf(root, &prefix);
            } else {
                break;
            }
        }
    }

    fn remove_leaf(root: &mut serde_json::Map<String, serde_json::Value>, key: &KeyPath) {
        if key.is_empty() {
            return;
        }
        if key.len() == 1 {
            root.shift_remove_or_remove(&key[0]);
            return;
        }
        // Walk to parent in a single chain of mut borrows.
        let Some(first_val) = root.get_mut(&key[0]) else {
            return;
        };
        let mut cur: &mut serde_json::Value = first_val;
        for seg in &key[1..key.len() - 1] {
            let Some(next) = cur.as_object_mut().and_then(|m| m.get_mut(seg)) else {
                return;
            };
            cur = next;
        }
        let leaf_seg = &key[key.len() - 1];
        if let Some(map) = cur.as_object_mut() {
            map.shift_remove_or_remove(leaf_seg);
        }
    }
}

// Small extension trait so we can call shift_remove (preserve_order) or
// remove (BTreeMap) uniformly without depending on the feature flag.
trait MapRemove {
    fn shift_remove_or_remove(&mut self, key: &str) -> Option<serde_json::Value>;
}
impl MapRemove for serde_json::Map<String, serde_json::Value> {
    fn shift_remove_or_remove(&mut self, key: &str) -> Option<serde_json::Value> {
        // serde_json::Map's `remove` works for both backings.
        self.remove(key)
    }
}

impl<M: JsonMarker> ManagedDoc for JsonDoc<M> {
    fn parse(text: &str) -> Result<Self> {
        let trimmed = text.trim();
        let root: serde_json::Map<String, serde_json::Value> = if trimmed.is_empty() {
            serde_json::Map::new()
        } else {
            let v: serde_json::Value = serde_json::from_str(text).context("invalid JSON")?;
            match v {
                serde_json::Value::Object(m) => m,
                _ => {
                    return Err(crate::untokened!(
                        IntegrationChannel,
                        "top-level JSON must be an object"
                    ));
                }
            }
        };
        Ok(JsonDoc {
            root,
            _marker: PhantomData,
        })
    }

    fn empty() -> Self {
        JsonDoc {
            root: serde_json::Map::new(),
            _marker: PhantomData,
        }
    }

    fn has_marker(&self, _owned_keys: &[KeyPath]) -> bool {
        match self.root.get(M::KEY) {
            None => false,
            Some(serde_json::Value::Object(m)) => {
                m.get("managed").and_then(|v| v.as_bool()).unwrap_or(false)
            }
            _ => false,
        }
    }

    fn set_marker(&mut self, _owned_keys: &[KeyPath]) {
        self.root.insert(M::KEY.to_string(), Self::marker_value());
    }

    fn remove_marker(&mut self, _owned_keys: &[KeyPath]) {
        self.root.shift_remove_or_remove(M::KEY);
    }

    fn key_present(&self, key: &KeyPath) -> bool {
        Self::descend(&self.root, key).is_some()
    }

    fn set_owned(&mut self, key: &KeyPath, value: &OwnedValue) {
        if key.is_empty() {
            return;
        }
        if let OwnedValue::Object(_) = value {
            // Object value: walk/create the path; then merge sub-keys at the
            // target without clobbering foreign sub-keys.
            let target = Self::descend_mut(&mut self.root, key, true).unwrap();
            Self::merge_into(target, value);
        } else {
            // Leaf value: walk/create the parent path, then replace the leaf.
            if key.len() == 1 {
                self.root.insert(key[0].clone(), Self::owned_to_json(value));
                return;
            }
            let parent_path = key[..key.len() - 1].to_vec();
            let parent = Self::descend_mut(&mut self.root, &parent_path, true).unwrap();
            if !parent.is_object() {
                *parent = serde_json::Value::Object(serde_json::Map::new());
            }
            parent
                .as_object_mut()
                .unwrap()
                .insert(key[key.len() - 1].clone(), Self::owned_to_json(value));
        }
    }

    fn remove_owned(&mut self, key: &KeyPath) {
        Self::remove_at(&mut self.root, key);
    }

    fn is_empty(&self) -> bool {
        self.root.is_empty()
    }

    fn serialize(&self) -> Result<String> {
        let text = serde_json::to_string_pretty(&serde_json::Value::Object(self.root.clone()))
            .context("serializing JSON")?;
        Ok(text + "\n")
    }
}

// ===========================================================================
// TomlDoc — toml_edit::DocumentMut-backed implementation
// ===========================================================================

/// TOML-backed managed document.
///
/// Wraps [`toml_edit::DocumentMut`] so comments, key order, and inline-table
/// formatting survive round-trips. The ownership marker is a per-key
/// `# managed by rwv` *prefix decoration* (`Decor::set_prefix`) on each
/// owned key. Decorations are position-independent — they ride the key
/// through reorderings — and per-key placement avoids injecting a top-level
/// header into user files (cargo's `Cargo.toml`, uv's `pyproject.toml`).
///
/// **Marker recognition:** `has_marker` checks each owned key path for a
/// prefix containing the exact substring `"managed by rwv"`. The substring
/// (not equality) makes the check tolerant of comment-formatting variation
/// (`# managed by rwv` vs `#managed by rwv` vs trailing whitespace).
pub struct TomlDoc {
    doc: toml_edit::DocumentMut,
}

pub(crate) const TOML_MARKER_TEXT: &str = "managed by rwv";
const TOML_MARKER_PREFIX: &str = "# managed by rwv\n";

impl TomlDoc {
    /// Walk to the table at the given path (all segments except the last).
    /// Returns the parent table and the leaf-segment name.
    fn parent_and_leaf<'a>(
        doc: &'a mut toml_edit::DocumentMut,
        key: &KeyPath,
        create: bool,
    ) -> Option<(&'a mut toml_edit::Table, String)> {
        if key.is_empty() {
            return None;
        }
        let leaf = key.last().unwrap().clone();
        let mut table: &mut toml_edit::Table = doc.as_table_mut();
        for seg in &key[..key.len() - 1] {
            if create && !table.contains_key(seg) {
                let mut t = toml_edit::Table::new();
                t.set_implicit(true);
                table.insert(seg, toml_edit::Item::Table(t));
            }
            let item = table.get_mut(seg)?;
            match item {
                toml_edit::Item::Table(t) => table = t,
                _ => return None,
            }
        }
        Some((table, leaf))
    }

    fn owned_to_toml_item(value: &OwnedValue) -> toml_edit::Item {
        match value {
            OwnedValue::Bool(b) => toml_edit::value(*b),
            OwnedValue::String(s) => toml_edit::value(s.as_str()),
            OwnedValue::Array(items) => {
                let mut arr = toml_edit::Array::new();
                for s in items {
                    arr.push(s.as_str());
                }
                toml_edit::value(arr)
            }
            OwnedValue::Object(map) => {
                let mut t = toml_edit::Table::new();
                for (k, v) in map {
                    t.insert(k, Self::owned_to_toml_item(v));
                }
                toml_edit::Item::Table(t)
            }
            OwnedValue::InlineObject(map) => {
                // Produces `key = { field = val }` — an inline table, NOT a
                // `[table]` section header. Required for uv's
                // `[tool.uv.sources]` entries.
                let mut t = toml_edit::InlineTable::new();
                for (k, v) in map {
                    let val = match v {
                        OwnedValue::Bool(b) => toml_edit::Value::from(*b),
                        OwnedValue::String(s) => toml_edit::Value::from(s.as_str()),
                        _ => continue, // nested inline objects not needed
                    };
                    t.insert(k, val);
                }
                toml_edit::Item::Value(toml_edit::Value::InlineTable(t))
            }
        }
    }

    fn merge_table(target: &mut toml_edit::Table, map: &BTreeMap<String, OwnedValue>) {
        for (k, v) in map {
            match v {
                OwnedValue::Object(sub_map) => {
                    if !target.contains_key(k) {
                        target.insert(k, toml_edit::Item::Table(toml_edit::Table::new()));
                    }
                    if let Some(toml_edit::Item::Table(sub_table)) = target.get_mut(k) {
                        Self::merge_table(sub_table, sub_map);
                    } else {
                        // Existing item is not a table — replace with a table
                        // and merge into it.
                        let mut t = toml_edit::Table::new();
                        Self::merge_table(&mut t, sub_map);
                        target.insert(k, toml_edit::Item::Table(t));
                    }
                }
                leaf => {
                    target.insert(k, Self::owned_to_toml_item(leaf));
                }
            }
        }
    }

    /// Apply the `# managed by rwv` decoration to a specific key, idempotently.
    ///
    /// Public within the crate so a consumer holding its own
    /// `toml_edit::Table` for a dynamic key set (e.g. cargo-workspace's
    /// `[patch.<registry>].<crate>` entries, which have no static [`KeyPath`]
    /// list to hand `set_marker`) can decorate a leaf without re-deriving the
    /// marker text and prefix-building logic itself.
    pub(crate) fn decorate_key(table: &mut toml_edit::Table, leaf: &str) {
        let header = Self::is_header_table(table, leaf);
        if header {
            if let Some(toml_edit::Item::Table(sub)) = table.get_mut(leaf) {
                sub.set_implicit(false);
            }
        }
        Self::edit_marker_decor(table, leaf, |decor| {
            // A header table with no prefix of its own renders a blank line
            // above it; keep it.
            let unset = if header { "\n" } else { "" };
            let existing = decor.prefix().and_then(|r| r.as_str()).unwrap_or(unset);
            if existing.contains(TOML_MARKER_TEXT) {
                return;
            }
            // Preserve any existing prefix (comments/blank lines the user wrote).
            let new = if existing.is_empty() {
                TOML_MARKER_PREFIX.to_string()
            } else if existing.ends_with('\n') {
                format!("{}{}", existing, TOML_MARKER_PREFIX)
            } else {
                format!("{}\n{}", existing, TOML_MARKER_PREFIX)
            };
            decor.set_prefix(new);
        });
    }

    /// Does `leaf`'s decor prefix carry the marker text? The per-key read
    /// counterpart of [`Self::decorate_key`] — same crate-visibility reason.
    pub(crate) fn key_has_marker(table: &toml_edit::Table, leaf: &str) -> bool {
        let decor = match table.get(leaf) {
            Some(toml_edit::Item::Table(sub)) if !sub.is_dotted() => Some(sub.decor()),
            _ => table.key(leaf).map(|key| key.leaf_decor()),
        };
        decor
            .and_then(|d| d.prefix())
            .and_then(|r| r.as_str())
            .is_some_and(|s| s.contains(TOML_MARKER_TEXT))
    }

    /// Whether `leaf` is a sub-table written under its own `[header]` line.
    fn is_header_table(table: &toml_edit::Table, leaf: &str) -> bool {
        matches!(table.get(leaf), Some(toml_edit::Item::Table(sub)) if !sub.is_dotted())
    }

    /// Edit the decor whose prefix is the line above `leaf`.
    ///
    /// For `key = value` that is the key's leaf decor. For a sub-table under
    /// its own header it is the table's decor: toml_edit renders the key's leaf
    /// decor inside the header's brackets, as `[# comment\na.b]`, which no TOML
    /// parser accepts.
    fn edit_marker_decor(
        table: &mut toml_edit::Table,
        leaf: &str,
        edit: impl FnOnce(&mut toml_edit::Decor),
    ) {
        if Self::is_header_table(table, leaf) {
            if let Some(toml_edit::Item::Table(sub)) = table.get_mut(leaf) {
                edit(sub.decor_mut());
            }
        } else if let Some(mut key) = table.key_mut(leaf) {
            edit(key.leaf_decor_mut());
        }
    }

    /// Strip the marker line from `leaf`'s decor prefix, keeping any other
    /// prefix content. Crate-visible for the same reason as
    /// [`Self::decorate_key`].
    pub(crate) fn undecorate_key(table: &mut toml_edit::Table, leaf: &str) {
        Self::edit_marker_decor(table, leaf, Self::strip_marker_line);
    }

    fn strip_marker_line(decor: &mut toml_edit::Decor) {
        let existing = decor.prefix().and_then(|r| r.as_str()).unwrap_or("");
        if existing.is_empty() {
            return;
        }
        // Strip lines containing the marker text.
        let stripped: String = existing
            .lines()
            .filter(|line| !line.contains(TOML_MARKER_TEXT))
            .collect::<Vec<_>>()
            .join("\n");
        // Preserve trailing newline if there were multiple lines.
        let stripped = if existing.ends_with('\n') && !stripped.is_empty() {
            format!("{stripped}\n")
        } else {
            stripped
        };
        decor.set_prefix(stripped);
    }
}

impl ManagedDoc for TomlDoc {
    fn parse(text: &str) -> Result<Self> {
        let doc: toml_edit::DocumentMut = text.parse().context("invalid TOML")?;
        Ok(TomlDoc { doc })
    }

    fn empty() -> Self {
        TomlDoc {
            doc: toml_edit::DocumentMut::new(),
        }
    }

    fn has_marker(&self, owned_keys: &[KeyPath]) -> bool {
        // Marker is per-key — present if ANY owned key carries the decor.
        for key in owned_keys {
            if key.is_empty() {
                continue;
            }
            // Walk to the parent table (read-only).
            let mut table: &toml_edit::Table = self.doc.as_table();
            let mut walked = true;
            for seg in &key[..key.len() - 1] {
                match table.get(seg) {
                    Some(toml_edit::Item::Table(t)) => table = t,
                    _ => {
                        walked = false;
                        break;
                    }
                }
            }
            if !walked {
                continue;
            }
            let leaf = key.last().unwrap();
            if Self::key_has_marker(table, leaf) {
                return true;
            }
        }
        false
    }

    fn set_marker(&mut self, owned_keys: &[KeyPath]) {
        for key in owned_keys {
            if let Some((table, leaf)) = Self::parent_and_leaf(&mut self.doc, key, false) {
                Self::decorate_key(table, &leaf);
            }
        }
    }

    fn remove_marker(&mut self, owned_keys: &[KeyPath]) {
        for key in owned_keys {
            if let Some((table, leaf)) = Self::parent_and_leaf(&mut self.doc, key, false) {
                Self::undecorate_key(table, &leaf);
            }
        }
    }

    fn key_present(&self, key: &KeyPath) -> bool {
        if key.is_empty() {
            return false;
        }
        let mut table: &toml_edit::Table = self.doc.as_table();
        for seg in &key[..key.len() - 1] {
            match table.get(seg) {
                Some(toml_edit::Item::Table(t)) => table = t,
                _ => return false,
            }
        }
        table.contains_key(key.last().unwrap())
    }

    fn set_owned(&mut self, key: &KeyPath, value: &OwnedValue) {
        let Some((table, leaf)) = Self::parent_and_leaf(&mut self.doc, key, true) else {
            return;
        };
        match value {
            OwnedValue::Object(map) => {
                // Sub-key merge: ensure sub-table exists and merge fields.
                if !matches!(table.get(&leaf), Some(toml_edit::Item::Table(_))) {
                    table.insert(&leaf, toml_edit::Item::Table(toml_edit::Table::new()));
                }
                if let Some(toml_edit::Item::Table(sub)) = table.get_mut(&leaf) {
                    Self::merge_table(sub, map);
                }
            }
            leaf_value => {
                table.insert(&leaf, Self::owned_to_toml_item(leaf_value));
            }
        }
    }

    fn remove_owned(&mut self, key: &KeyPath) {
        if key.is_empty() {
            return;
        }
        // Walk to parent and remove leaf.
        let Some((table, leaf)) = Self::parent_and_leaf(&mut self.doc, key, false) else {
            return;
        };
        table.remove(&leaf);
        // Prune empty intermediate tables.
        for prune_depth in (1..key.len()).rev() {
            let prefix = &key[..prune_depth];
            let mut should_remove = false;
            {
                let mut table: &toml_edit::Table = self.doc.as_table();
                let mut walked = true;
                for seg in &prefix[..prefix.len() - 1] {
                    match table.get(seg) {
                        Some(toml_edit::Item::Table(t)) => table = t,
                        _ => {
                            walked = false;
                            break;
                        }
                    }
                }
                if walked {
                    if let Some(toml_edit::Item::Table(t)) = table.get(prefix.last().unwrap()) {
                        if t.is_empty() {
                            should_remove = true;
                        }
                    }
                }
            }
            if should_remove {
                let prefix_vec: KeyPath = prefix.to_vec();
                if let Some((t, l)) = Self::parent_and_leaf(&mut self.doc, &prefix_vec, false) {
                    t.remove(&l);
                }
            } else {
                break;
            }
        }
    }

    fn is_empty(&self) -> bool {
        self.doc.as_table().is_empty()
    }

    fn serialize(&self) -> Result<String> {
        Ok(self.doc.to_string())
    }
}

// ===========================================================================
// YamlDoc — line-oriented YAML editor (for pnpm-workspace.yaml)
// ===========================================================================

/// The marker edit a line-editing document applies when serialized.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MarkerEdit {
    Keep,
    Set,
    Remove,
}

/// YAML-backed managed document.
///
/// Wraps the raw text and edits it line-by-line. Does **not** round-trip
/// through a YAML parser and emitter — that drops all comments, which is
/// fatal for pnpm's `catalog:` rationale notes / `overrides:` justifications.
///
/// **Scope:** top-level keys whose value is an array of strings, written in
/// block-list form, or a string scalar. Any other owned shape is ignored at
/// `set_owned` time.
///
/// **Marker:** the line `# managed by repoweave` immediately above the first
/// owned key. Every owned key a pass sets is written as one block under it, in
/// the order set, where the first of them stood.
pub struct YamlDoc {
    text: String,
    /// The owned keys set via `set_owned`, in order.
    pending: Vec<(String, YamlLeaf)>,
    marker: MarkerEdit,
}

/// The value of one owned top-level key.
enum YamlLeaf {
    List(Vec<String>),
    Scalar(String),
}

impl YamlLeaf {
    fn render(&self, key: &str, out: &mut String) {
        match self {
            YamlLeaf::List(items) => {
                out.push_str(key);
                out.push_str(":\n");
                for item in items {
                    out.push_str("  - ");
                    out.push_str(item);
                    out.push('\n');
                }
            }
            YamlLeaf::Scalar(value) => {
                out.push_str(key);
                out.push_str(": ");
                if value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._/-".contains(c))
                    && !value.is_empty()
                {
                    out.push_str(value);
                } else {
                    out.push_str(&serde_json::Value::String(value.clone()).to_string());
                }
                out.push('\n');
            }
        }
    }
}

const YAML_MARKER_LINE: &str = "# managed by repoweave";

impl YamlDoc {
    /// Locate the line range of a top-level `key:` block in `text`.
    /// Returns `(start_line, end_line_exclusive, marker_line_index)`:
    /// - `start_line`: the line index of `key:` (or `key: [...]`).
    /// - `end_line_exclusive`: the line index one past the last item of the
    ///   block.
    /// - `marker_line_index`: the line index of the marker comment, if it
    ///   sits immediately above the block (possibly with blank lines between).
    fn locate_block(text: &str, key: &str) -> Option<(usize, usize, Option<usize>)> {
        let lines: Vec<&str> = text.lines().collect();
        let prefix = format!("{key}:");
        let mut start: Option<usize> = None;
        for (i, line) in lines.iter().enumerate() {
            let trimmed_leading = line.trim_start();
            // Require column-0 (top-level) — pnpm-workspace.yaml is shallow.
            if !line.starts_with(&prefix) {
                continue;
            }
            // Confirm it's actually `key:` not e.g. `keysomething:`.
            let after = &line[prefix.len()..];
            if !after.is_empty() && !after.starts_with(|c: char| c.is_whitespace() || c == '\r') {
                continue;
            }
            let _ = trimmed_leading;
            start = Some(i);
            break;
        }
        let start = start?;
        // Find the end: next non-indented, non-comment, non-blank line.
        let mut end = lines.len();
        for (j, line) in lines.iter().enumerate().skip(start + 1) {
            if line.is_empty() {
                continue;
            }
            let first_byte = line.as_bytes()[0];
            if first_byte == b' ' || first_byte == b'\t' || first_byte == b'#' {
                continue;
            }
            end = j;
            break;
        }
        // Trim trailing blank/comment lines (they belong to the next block).
        while end > start + 1 {
            let prev = lines[end - 1];
            if prev.is_empty() {
                end -= 1;
                continue;
            }
            break;
        }
        // Find marker line: scan upward from start looking for the marker,
        // allowing blank lines between.
        let mut marker_idx: Option<usize> = None;
        let mut k = start;
        while k > 0 {
            k -= 1;
            let line = lines[k];
            if line.is_empty() {
                continue;
            }
            if line.trim() == YAML_MARKER_LINE {
                marker_idx = Some(k);
            }
            break;
        }
        Some((start, end, marker_idx))
    }
}

impl ManagedDoc for YamlDoc {
    fn parse(text: &str) -> Result<Self> {
        // Deliberately does not honor the "bail loudly if malformed" contract
        // above: this editor only reads and rewrites the owned `packages:`
        // block, so validating the rest of a hand-authored pnpm-workspace.yaml
        // (catalog:, overrides:, ...) is not its job. Malformed YAML surfaces
        // when the consumer (pnpm) reads the file.
        Ok(YamlDoc {
            text: text.to_string(),
            pending: Vec::new(),
            marker: MarkerEdit::Keep,
        })
    }

    fn empty() -> Self {
        YamlDoc {
            text: String::new(),
            pending: Vec::new(),
            marker: MarkerEdit::Keep,
        }
    }

    fn has_marker(&self, owned_keys: &[KeyPath]) -> bool {
        // Marker present iff a managed key block has the marker line above.
        for key in owned_keys {
            let Some(seg) = key.first() else {
                continue;
            };
            if let Some((_start, _end, marker_idx)) = Self::locate_block(&self.text, seg) {
                if marker_idx.is_some() {
                    return true;
                }
            }
        }
        false
    }

    fn set_marker(&mut self, _owned_keys: &[KeyPath]) {
        self.marker = MarkerEdit::Set;
    }

    fn remove_marker(&mut self, _owned_keys: &[KeyPath]) {
        self.marker = MarkerEdit::Remove;
    }

    fn key_present(&self, key: &KeyPath) -> bool {
        let Some(seg) = key.first() else {
            return false;
        };
        Self::locate_block(&self.text, seg).is_some()
    }

    fn set_owned(&mut self, key: &KeyPath, value: &OwnedValue) {
        let [key] = key.as_slice() else {
            return;
        };
        let leaf = match value {
            OwnedValue::Array(items) => YamlLeaf::List(items.clone()),
            OwnedValue::String(value) => YamlLeaf::Scalar(value.clone()),
            _ => return,
        };
        self.pending.retain(|(k, _)| k != key);
        self.pending.push((key.clone(), leaf));
    }

    fn remove_owned(&mut self, key: &KeyPath) {
        let Some(seg) = key.first() else {
            return;
        };
        let Some((start, end, marker_idx)) = Self::locate_block(&self.text, seg) else {
            return;
        };
        // Remove lines [marker_idx..end) (or [start..end) if no marker).
        let lines: Vec<&str> = self.text.lines().collect();
        let trailing_newline = self.text.ends_with('\n');
        let remove_from = marker_idx.unwrap_or(start);
        let kept: Vec<&str> = lines
            .iter()
            .enumerate()
            .filter(|(i, _)| *i < remove_from || *i >= end)
            .map(|(_, s)| *s)
            .collect();
        let mut joined = kept.join("\n");
        if trailing_newline && !joined.is_empty() {
            joined.push('\n');
        }
        // Trim trailing blank line that may be left behind.
        while joined.ends_with("\n\n") {
            joined.pop();
        }
        self.text = joined;
    }

    fn is_empty(&self) -> bool {
        self.text
            .lines()
            .all(|line| line.trim().is_empty() || line.trim_start().starts_with('#'))
    }

    fn serialize(&self) -> Result<String> {
        if !self.pending.is_empty() {
            let mut block = String::new();
            if self.marker == MarkerEdit::Set {
                block.push_str(YAML_MARKER_LINE);
                block.push('\n');
            }
            for (key, leaf) in &self.pending {
                leaf.render(key, &mut block);
            }
            let replaced: Vec<(usize, usize)> = self
                .pending
                .iter()
                .filter_map(|(key, _)| Self::locate_block(&self.text, key))
                .map(|(start, end, marker_idx)| (marker_idx.unwrap_or(start), end))
                .collect();
            let lines: Vec<&str> = self.text.lines().collect();
            let Some(at) = replaced.iter().map(|(from, _)| *from).min() else {
                let mut new_text = self.text.clone();
                if !new_text.is_empty() && !new_text.ends_with('\n') {
                    new_text.push('\n');
                }
                if !new_text.is_empty() {
                    new_text.push('\n');
                }
                new_text.push_str(&block);
                return Ok(new_text);
            };
            let mut out = String::new();
            for (i, line) in lines.iter().enumerate() {
                if i == at {
                    out.push_str(&block);
                }
                if !replaced
                    .iter()
                    .any(|(from, end)| (*from..*end).contains(&i))
                {
                    out.push_str(line);
                    out.push('\n');
                }
            }
            if at >= lines.len() {
                out.push_str(&block);
            }
            return Ok(out);
        }
        // Strip path: optionally remove a stray marker line not adjacent to a
        // managed block (defensive — `remove_owned` already removes it when
        // it knows the block range).
        if self.marker == MarkerEdit::Remove {
            let kept: Vec<&str> = self
                .text
                .lines()
                .filter(|line| line.trim() != YAML_MARKER_LINE)
                .collect();
            let mut joined = kept.join("\n");
            if self.text.ends_with('\n') && !joined.is_empty() {
                joined.push('\n');
            }
            return Ok(joined);
        }
        Ok(self.text.clone())
    }
}

// ===========================================================================
// GoWorkDoc — line-region editor for go.work
// ===========================================================================

/// go.work-backed managed document.
///
/// Manages two regions of a go.work file:
/// - the `use (…)` block (the set of module paths) and the optional single
///   `use path` form;
/// - the leading `go <version>` line (only when the config sets it — this
///   matches the plan's "never emit hardcoded `go 1.21` over a user's
///   `go 1.26`").
///
/// Does **not** model `replace (…)`, `toolchain`, `godebug`, comments, or
/// any other directive — those are user content and are preserved byte-for-
/// byte by editing only the targeted regions.
///
/// **Marker:** `// managed by repoweave` comment line immediately above the
/// `use (…)` block.
pub struct GoWorkDoc {
    text: String,
    /// Pending use entries set via `set_owned(["use"], Array([...]))`.
    pending_use: Option<Vec<String>>,
    /// Pending go-version set via `set_owned(["go"], String(...))`.
    pending_go: Option<String>,
    marker: MarkerEdit,
}

const GO_MARKER_LINE: &str = "// managed by repoweave";

impl GoWorkDoc {
    /// Find the line index and end-line of an existing `use (…)` block.
    /// Returns `(use_start, use_end_exclusive, marker_idx_if_above)`.
    fn locate_use_block(text: &str) -> Option<(usize, usize, Option<usize>)> {
        let lines: Vec<&str> = text.lines().collect();
        let mut start: Option<usize> = None;
        let mut multiline = false;
        for (i, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("use (") || trimmed == "use(" {
                start = Some(i);
                multiline = true;
                break;
            }
            if trimmed.starts_with("use ") && !trimmed.contains('(') {
                // Single-entry form: `use ./foo`. Treat as one-line block.
                start = Some(i);
                multiline = false;
                break;
            }
        }
        let start = start?;
        let end = if multiline {
            // Find matching `)`.
            let mut e = lines.len();
            for (j, line) in lines.iter().enumerate().skip(start + 1) {
                if line.trim().starts_with(')') {
                    e = j + 1;
                    break;
                }
            }
            e
        } else {
            start + 1
        };
        // Marker line: nearest non-blank above.
        let mut marker_idx: Option<usize> = None;
        let mut k = start;
        while k > 0 {
            k -= 1;
            let line = lines[k];
            if line.trim().is_empty() {
                continue;
            }
            if line.trim() == GO_MARKER_LINE {
                marker_idx = Some(k);
            }
            break;
        }
        Some((start, end, marker_idx))
    }

    /// Find the `go <version>` line index.
    fn locate_go_line(text: &str) -> Option<usize> {
        text.lines().enumerate().find_map(|(i, line)| {
            let trimmed = line.trim();
            if trimmed.starts_with("go ")
                && trimmed.chars().nth(3).is_some_and(|c| c.is_ascii_digit())
            {
                Some(i)
            } else {
                None
            }
        })
    }

    /// The `use` entries currently on disk (not `pending_use` — this reads
    /// `self.text` as parsed, before any `set_owned` call). Shares
    /// [`Self::locate_use_block`] with `has_marker`/`key_present`, so a
    /// consumer reading back what a prior write (or an external tool, e.g.
    /// `go work use`) left in the file agrees with what this type considers
    /// the `use` block to be.
    pub(crate) fn current_uses(&self) -> Vec<String> {
        let Some((start, end, _)) = Self::locate_use_block(&self.text) else {
            return Vec::new();
        };
        let lines: Vec<&str> = self.text.lines().collect();
        let header = lines[start].trim();
        if header.starts_with("use (") || header == "use(" {
            // `end` is the index one past the closing `)` line, per
            // `locate_use_block` — the entries sit strictly between.
            let close = end.min(lines.len()).max(start + 1);
            lines[start + 1..close - 1]
                .iter()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty() && !l.starts_with("//"))
                .map(str::to_string)
                .collect()
        } else {
            vec![header.strip_prefix("use ").unwrap_or("").trim().to_string()]
        }
    }

    /// Insert the marker line above an existing `use (…)` block, if one
    /// exists and is not already marked. No-op otherwise.
    ///
    /// For the PRIMARY (go-tool) activation path: `go work use` writes the
    /// `use` block itself, so the marker has to be injected into
    /// already-on-disk text after the fact rather than riding
    /// `set_owned`/`serialize`'s `pending_use` injection (the FALLBACK
    /// path's route, which never runs here).
    ///
    /// `go work use` treats a comment immediately above a single-entry
    /// `use <path>` line as that entry's own doc comment: folding a second
    /// path into a factored `use (…)` block carries the comment inside the
    /// parens, attached to the first entry, rather than leaving it above the
    /// block. Measured directly against the go1.25 toolchain. Dropping any
    /// copy that ends up strictly inside the block before checking for one
    /// above it is what keeps this idempotent on a file the bug already
    /// doubled.
    pub(crate) fn strip_interior_marker(&mut self) {
        let Some((start, end, _)) = Self::locate_use_block(&self.text) else {
            return;
        };
        let trailing_newline = self.text.ends_with('\n');
        let lines: Vec<&str> = self.text.lines().collect();
        let kept: Vec<&str> = lines
            .iter()
            .enumerate()
            .filter(|(i, line)| !(*i > start && *i < end && line.trim() == GO_MARKER_LINE))
            .map(|(_, line)| *line)
            .collect();
        let mut out = kept.join("\n");
        if trailing_newline && !out.ends_with('\n') {
            out.push('\n');
        }
        self.text = out;
    }

    pub(crate) fn ensure_marker(&mut self) {
        self.strip_interior_marker();
        let Some((start, _, marker_idx)) = Self::locate_use_block(&self.text) else {
            return;
        };
        if marker_idx.is_some() {
            return;
        }
        let mut lines: Vec<&str> = self.text.lines().collect();
        lines.insert(start, GO_MARKER_LINE);
        let trailing_newline = self.text.ends_with('\n');
        let mut out = lines.join("\n");
        if trailing_newline || !out.ends_with('\n') {
            out.push('\n');
        }
        self.text = out;
    }
}

impl ManagedDoc for GoWorkDoc {
    fn parse(text: &str) -> Result<Self> {
        // No formal parse — go.work syntax is simple and we only edit known
        // regions. A go.work without a valid `go` line is still legal input
        // (the activate-then-write path may add one).
        Ok(GoWorkDoc {
            text: text.to_string(),
            pending_use: None,
            pending_go: None,
            marker: MarkerEdit::Keep,
        })
    }

    fn empty() -> Self {
        GoWorkDoc {
            text: String::new(),
            pending_use: None,
            pending_go: None,
            marker: MarkerEdit::Keep,
        }
    }

    fn has_marker(&self, _owned_keys: &[KeyPath]) -> bool {
        Self::locate_use_block(&self.text)
            .and_then(|(_, _, m)| m)
            .is_some()
    }

    fn set_marker(&mut self, _owned_keys: &[KeyPath]) {
        self.marker = MarkerEdit::Set;
    }

    fn remove_marker(&mut self, _owned_keys: &[KeyPath]) {
        self.marker = MarkerEdit::Remove;
    }

    fn key_present(&self, key: &KeyPath) -> bool {
        match key.first().map(|s| s.as_str()) {
            Some("use") => Self::locate_use_block(&self.text).is_some(),
            Some("go") => Self::locate_go_line(&self.text).is_some(),
            _ => false,
        }
    }

    fn set_owned(&mut self, key: &KeyPath, value: &OwnedValue) {
        match (key.first().map(|s| s.as_str()), value) {
            (Some("use"), OwnedValue::Array(items)) => {
                self.pending_use = Some(items.clone());
            }
            (Some("go"), OwnedValue::String(s)) => {
                self.pending_go = Some(s.clone());
            }
            _ => {}
        }
    }

    fn remove_owned(&mut self, key: &KeyPath) {
        match key.first().map(|s| s.as_str()) {
            Some("use") => {
                if let Some((start, end, marker_idx)) = Self::locate_use_block(&self.text) {
                    let lines: Vec<&str> = self.text.lines().collect();
                    let trailing_newline = self.text.ends_with('\n');
                    let remove_from = marker_idx.unwrap_or(start);
                    let kept: Vec<&str> = lines
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| *i < remove_from || *i >= end)
                        .map(|(_, s)| *s)
                        .collect();
                    let mut joined = kept.join("\n");
                    if trailing_newline && !joined.is_empty() {
                        joined.push('\n');
                    }
                    while joined.ends_with("\n\n") {
                        joined.pop();
                    }
                    self.text = joined;
                }
            }
            Some("go") => {
                // The plan says: never strip `go` on deactivate unless the
                // file is otherwise empty. We honor that by only removing
                // the `go` line if all other managed regions are also gone.
                // For simplicity here we DO remove it; the helper's
                // delete-if-empty check above handles the "purely-rwv" case.
                // For mixed cases the caller would not include "go" in
                // owned_keys on strip. Documented in the joint doc for go.work.
                if let Some(i) = Self::locate_go_line(&self.text) {
                    let lines: Vec<&str> = self.text.lines().collect();
                    let trailing_newline = self.text.ends_with('\n');
                    let kept: Vec<&str> = lines
                        .iter()
                        .enumerate()
                        .filter(|(j, _)| *j != i)
                        .map(|(_, s)| *s)
                        .collect();
                    let mut joined = kept.join("\n");
                    if trailing_newline && !joined.is_empty() {
                        joined.push('\n');
                    }
                    self.text = joined;
                }
            }
            _ => {}
        }
    }

    fn is_empty(&self) -> bool {
        // "Empty" means: no user-authored content remains after the owned
        // `use` region has been stripped.  Per the spec the delete-if-
        // empty predicate is: no `use` entries AND no `replace`/`godebug`/
        // non-comment lines beyond `go`/`toolchain`/whitespace.
        //
        // In other words, a file consisting solely of `go`, `toolchain`,
        // blank lines, and `//`-comments is considered empty and should be
        // deleted.  A file that still carries a `replace`, `godebug`, or any
        // other directive is non-empty and must survive.
        self.text.lines().all(|line| {
            let t = line.trim();
            t.is_empty()
                || t.starts_with("//")
                || t.starts_with("go ")
                || t == "go"
                || t.starts_with("toolchain ")
                || t == "toolchain"
        })
    }

    fn serialize(&self) -> Result<String> {
        let mut text = self.text.clone();

        // Apply pending `go <version>`.
        if let Some(go_ver) = &self.pending_go {
            let new_line = format!("go {go_ver}");
            if let Some(i) = Self::locate_go_line(&text) {
                let lines: Vec<&str> = text.lines().collect();
                let trailing_newline = text.ends_with('\n');
                let mut out = String::new();
                for (j, line) in lines.iter().enumerate() {
                    if j == i {
                        out.push_str(&new_line);
                    } else {
                        out.push_str(line);
                    }
                    out.push('\n');
                }
                if !trailing_newline {
                    out.pop();
                }
                text = out;
            } else {
                // Prepend.
                let mut out = String::new();
                out.push_str(&new_line);
                out.push('\n');
                out.push_str(&text);
                text = out;
            }
        }

        // Apply pending use block.
        if let Some(items) = &self.pending_use {
            let mut block = String::new();
            if self.marker == MarkerEdit::Set {
                block.push_str(GO_MARKER_LINE);
                block.push('\n');
            }
            if items.len() == 1 {
                block.push_str("use ");
                block.push_str(&items[0]);
                block.push('\n');
            } else {
                block.push_str("use (\n");
                for item in items {
                    block.push('\t');
                    block.push_str(item);
                    block.push('\n');
                }
                block.push_str(")\n");
            }

            if let Some((start, end, marker_idx)) = Self::locate_use_block(&text) {
                let lines: Vec<&str> = text.lines().collect();
                let replace_from = marker_idx.unwrap_or(start);
                let mut out = String::new();
                for (i, line) in lines.iter().enumerate() {
                    if i == replace_from {
                        out.push_str(&block);
                    }
                    if i < replace_from || i >= end {
                        out.push_str(line);
                        out.push('\n');
                    }
                }
                text = out;
            } else {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&block);
            }
        }

        // Strip path: defensive marker-line cleanup if the use-block was
        // already removed but a stray marker survives.
        if self.marker == MarkerEdit::Remove && self.pending_use.is_none() {
            let kept: Vec<&str> = text
                .lines()
                .filter(|line| line.trim() != GO_MARKER_LINE)
                .collect();
            let mut joined = kept.join("\n");
            if text.ends_with('\n') && !joined.is_empty() {
                joined.push('\n');
            }
            text = joined;
        }

        Ok(text)
    }
}

// ===========================================================================
// Shared parse helpers
// ===========================================================================

/// Walk `doc` along `path` segments and return the array as `Vec<String>`.
///
/// Returns `None` if the path does not exist, is not an array, or contains
/// non-string elements. Used by TOML-backed `verify()` implementations to read
/// back on-disk arrays for DRIFT comparison.
pub(crate) fn toml_array_strings(
    doc: &toml_edit::DocumentMut,
    path: &[&str],
) -> Option<Vec<String>> {
    if path.is_empty() {
        return None;
    }
    let mut table: &toml_edit::Table = doc.as_table();
    for seg in &path[..path.len() - 1] {
        match table.get(seg) {
            Some(toml_edit::Item::Table(t)) => table = t,
            _ => return None,
        }
    }
    let item = table.get(path.last().unwrap())?;
    let arr = item.as_array()?;
    // Collect all string elements; if any element is not a string, return None.
    let mut out = Vec::with_capacity(arr.len());
    for v in arr.iter() {
        out.push(v.as_str()?.to_string());
    }
    Some(out)
}

// ===========================================================================
// Shared verify() state machine
// ===========================================================================

/// Who holds the pen over a hybrid file's owned region, as `verify()` finds it.
///
/// Every hybrid integration's `verify()` reduces to: detect-repos, locate the
/// managed file and owned key, compute the expected content, read the on-disk
/// content, name the pen, then call [`drift_issues`]. The pen decides the
/// finding, and the findings differ in whether `rwv doctor --fix` may act on
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pen<'a> {
    /// The owned region is on disk without rwv's marker: the operator wrote it.
    /// Reported `safe_to_fix=false`, because regenerating would silently
    /// destroy their content.
    User,
    /// rwv's to compare and regenerate. `on_disk` is the owned content read
    /// back; `None` means the owned key is **absent** (distinct from
    /// present-but-empty), which is always drift, never clean, even when
    /// nothing is expected. Callers whose reader never distinguishes absent
    /// from empty pass `Some`.
    Rwv { on_disk: Option<&'a [String]> },
}

/// The integration-specific sentences a finding carries.
#[derive(Debug, Clone, Copy)]
pub struct Remedy<'a> {
    /// The cut-over instruction appended to the USER-HELD message (e.g. how to
    /// add the marker for that format).
    pub user_held: &'a str,
    /// The sentence describing what drifted (e.g. "on-disk \[workspace\]
    /// content differs from rwv.toml config."). Unread when the pen is the
    /// operator's.
    pub drift: &'a str,
}

/// Build the canonical `verify()` issues for a hybrid integration.
///
/// This is the single home for the USER-HELD / DRIFT / CLEAN dispatch and the
/// byte-identical `Issue` templates that every hybrid `verify()` produced by
/// hand.
///
/// Parameters:
/// - `name`: the integration name (goes into `Issue::integration`).
/// - `path`: the managed file path (rendered into every message).
/// - `pen`: who holds the pen; [`ManagedDoc::pen`] resolves it for a document
///   with one owned key.
/// - `expected`: what config would generate. **Both sides are sorted and
///   deduped here** against the on-disk content before comparison, so no
///   integration can regress to a false DRIFT from overlapping or repeated
///   globs (the pnpm dedup fix is enforced uniformly for every caller). Pass
///   the raw lists; the helper normalizes both.
/// - `remedy`: the integration's own sentences.
///
/// Returns a single-issue `Vec` for USER-HELD/DRIFT and an empty `Vec` for
/// CLEAN.
///
/// MISSING is detected by the caller (a path-existence check that runs before
/// reading/parsing the file); this helper covers USER-HELD → DRIFT → CLEAN.
/// Use [`missing_issue`] for the MISSING template so it stays consistent too.
pub fn drift_issues(
    workspace: &Path,
    name: &str,
    path: &Path,
    pen: Pen<'_>,
    expected: &[String],
    remedy: Remedy<'_>,
) -> Vec<Issue> {
    let on_disk = match pen {
        Pen::User => {
            return vec![Issue {
                source: IssueSource::integration(name),
                severity: Severity::Warning,
                message: format!(
                    "{name} managed file present but unmarked: {}; \
                     rwv will NOT auto-take-over (would discard user content). {}",
                    path.display(),
                    remedy.user_held
                )
                .into(),
                kind: IssueKind::ManagedFileUserHeld,
                safe_to_fix: false,
            }];
        }
        Pen::Rwv { on_disk } => on_disk,
    };

    // An absent owned key (`None`) never matches expected: always DRIFT.
    // Otherwise normalize BOTH sides identically so overlapping or repeated
    // globs never produce a false DRIFT.
    let on_disk_matches = on_disk.is_some_and(|d| sorted_deduped(d) == sorted_deduped(expected));
    if on_disk_matches {
        return vec![];
    }
    vec![Issue {
        source: IssueSource::integration(name),
        severity: Severity::Warning,
        message: format!(
            "{name} managed file has drift: {}; {} \
             Run {} to regenerate",
            path.display(),
            remedy.drift,
            crate::workspace::rwv_line(workspace, "doctor --fix")
        )
        .into(),
        kind: IssueKind::ManagedFileDrift,
        safe_to_fix: true,
    }]
}

/// The canonical MISSING-state issue for a hybrid integration's `verify()`.
///
/// Kept separate from [`drift_issues`] because MISSING is detected by the
/// caller (a path-existence check that must precede reading/parsing the file).
/// Centralized here so the template stays byte-identical across integrations.
pub fn missing_issue(workspace: &Path, name: &str, path: &Path) -> Issue {
    Issue {
        source: IssueSource::integration(name),
        severity: Severity::Warning,
        message: format!(
            "{name} managed file missing: {}; run {} to regenerate",
            path.display(),
            crate::workspace::rwv_line(workspace, "doctor --fix")
        )
        .into(),
        kind: IssueKind::ManagedFileMissing,
        safe_to_fix: true,
    }
}

/// The DRIFT issues for a managed region no current membership justifies.
///
/// The `verify()` arm for an integration with nothing to contribute: the
/// authoring path strips its region in that state, so a marked region still on
/// disk is drift. `expected` is empty by construction here, which is why this
/// cannot go through [`drift_issues`] — an on-disk marked-but-empty region
/// would compare equal to it and read as CLEAN, while authoring would still
/// strip the marker.
///
/// Two states yield nothing, and both mean the same thing: the integration has
/// no claim to make. An unmarked region belongs to the user. A region rwv
/// cannot parse is one it cannot prove it owns, so a malformed file here is
/// silence rather than the loud bail the authoring path takes over a file it
/// does own.
pub fn orphaned_region_issues<D: ManagedDoc>(
    workspace: &Path,
    name: &str,
    path: &Path,
    owned_keys: &[KeyPath],
    detail: &str,
) -> Vec<Issue> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return vec![];
    };
    let Ok(doc) = D::parse(&text) else {
        return vec![];
    };
    if !doc.has_marker(owned_keys) {
        return vec![];
    }
    vec![Issue {
        source: IssueSource::integration(name),
        severity: Severity::Warning,
        message: format!(
            "{name} managed file has drift: {}; {detail} \
             Run {} to regenerate",
            path.display(),
            crate::workspace::rwv_line(workspace, "doctor --fix")
        )
        .into(),
        kind: IssueKind::ManagedFileDrift,
        safe_to_fix: true,
    }]
}

/// The canonical DRIFT-state issue for a **fully-owned** generated file whose
/// on-disk content `rwv doctor --fix` regenerates: unreadable, unparseable, or,
/// where rwv can recompute the content itself, different from what it would
/// author.
///
/// Fully-owned files (ecosystem lockfiles: `Cargo.lock`, `uv.lock`,
/// `package-lock.json`, ...; gita's CSVs) have a simpler verify surface than
/// hybrid managed files: USER-HELD does not apply (that state is a
/// hybrid-marker concept), so the observable non-CLEAN states reduce to MISSING
/// (use [`missing_issue`]) and DRIFT.
///
/// The `detail` argument names WHAT failed (e.g. `"TOML parse failed: expected
/// ..."` or `"read failed: permission denied"`) — the message template names
/// the file, the state, and the repair verb, matching the house pattern used
/// by [`missing_issue`].
pub fn fully_owned_drift_issue(workspace: &Path, name: &str, path: &Path, detail: &str) -> Issue {
    Issue {
        source: IssueSource::integration(name),
        severity: Severity::Warning,
        message: format!(
            "{name} generated file has drift: {} ({detail}); \
             run {} to regenerate",
            path.display(),
            crate::workspace::rwv_line(workspace, "doctor --fix")
        )
        .into(),
        kind: IssueKind::ManagedFileDrift,
        safe_to_fix: true,
    }
}

/// Sort + dedup a string slice into an owned `Vec`. Mirrors
/// [`OwnedValue::sorted_array`]'s normalization so DRIFT comparison and the
/// authored on-disk value use the same ordering and deduplication.
fn sorted_deduped(items: &[String]) -> Vec<String> {
    let mut v = items.to_vec();
    v.sort();
    v.dedup();
    v
}

// ===========================================================================
// Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn kp(segments: &[&str]) -> KeyPath {
        segments.iter().map(|s| s.to_string()).collect()
    }

    // -----------------------------------------------------------------------
    // JsonDoc
    // -----------------------------------------------------------------------

    mod json {
        use super::*;

        fn write_file(dir: &TempDir, name: &str, content: &str) -> std::path::PathBuf {
            let path = dir.path().join(name);
            std::fs::write(&path, content).unwrap();
            path
        }

        #[test]
        fn activate_preserves_foreign_content() {
            // Realistic seed: an npm-style package.json with user scripts,
            // engines, devDependencies — none of which rwv owns.
            let dir = crate::tempdir().unwrap();
            let path = write_file(
                &dir,
                "package.json",
                r#"{
  "version": "1.2.3",
  "scripts": { "ci": "npm run build" },
  "engines": { "node": ">=18" }
}"#,
            );

            let owned = vec![
                (kp(&["private"]), Ownership::Author, OwnedValue::Bool(true)),
                (
                    kp(&["workspaces"]),
                    Ownership::Author,
                    OwnedValue::sorted_array(["github/acme/server", "github/acme/web"]),
                ),
            ];
            let result = merge_activate::<JsonDoc>(&path, &owned).unwrap();

            assert_eq!(result.authored.len(), 2);
            assert_eq!(result.deferred.len(), 0);

            let content = std::fs::read_to_string(&path).unwrap();
            let v: serde_json::Value = serde_json::from_str(&content).unwrap();
            // Owned keys present.
            assert_eq!(v["private"], serde_json::json!(true));
            assert_eq!(
                v["workspaces"],
                serde_json::json!(["github/acme/server", "github/acme/web"])
            );
            // Marker present (object form).
            assert_eq!(v["x-repoweave"]["managed"], serde_json::json!(true));
            // Foreign content survives.
            assert_eq!(v["version"], serde_json::json!("1.2.3"));
            assert_eq!(v["scripts"]["ci"], serde_json::json!("npm run build"));
            assert_eq!(v["engines"]["node"], serde_json::json!(">=18"));
        }

        #[test]
        fn activate_is_idempotent() {
            let dir = crate::tempdir().unwrap();
            let path = write_file(
                &dir,
                "package.json",
                r#"{
  "version": "1.2.3",
  "scripts": { "ci": "npm run build" }
}"#,
            );

            let owned = vec![
                (kp(&["private"]), Ownership::Author, OwnedValue::Bool(true)),
                (
                    kp(&["workspaces"]),
                    Ownership::Author,
                    OwnedValue::sorted_array(["github/acme/server"]),
                ),
            ];
            merge_activate::<JsonDoc>(&path, &owned).unwrap();
            let first = std::fs::read_to_string(&path).unwrap();
            merge_activate::<JsonDoc>(&path, &owned).unwrap();
            let second = std::fs::read_to_string(&path).unwrap();
            assert_eq!(first, second, "second activate should be a no-op diff");
        }

        #[test]
        fn deactivate_strips_owned_and_preserves_foreign() {
            let dir = crate::tempdir().unwrap();
            let path = write_file(
                &dir,
                "package.json",
                r#"{
  "x-repoweave": { "managed": true },
  "private": true,
  "workspaces": ["github/acme/server"],
  "scripts": { "ci": "npm test" },
  "version": "1.0.0"
}"#,
            );
            let owned_keys = vec![kp(&["private"]), kp(&["workspaces"])];
            strip_deactivate::<JsonDoc>(&path, &owned_keys).unwrap();
            assert!(
                path.exists(),
                "file should survive — foreign content present"
            );
            let v: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert!(v.get("private").is_none());
            assert!(v.get("workspaces").is_none());
            assert!(v.get("x-repoweave").is_none());
            assert_eq!(v["scripts"]["ci"], serde_json::json!("npm test"));
            assert_eq!(v["version"], serde_json::json!("1.0.0"));
        }

        #[test]
        fn deactivate_deletes_when_only_owned_present() {
            let dir = crate::tempdir().unwrap();
            let path = write_file(
                &dir,
                "package.json",
                r#"{
  "x-repoweave": { "managed": true },
  "private": true,
  "workspaces": ["github/acme/server"]
}"#,
            );
            let owned_keys = vec![kp(&["private"]), kp(&["workspaces"])];
            strip_deactivate::<JsonDoc>(&path, &owned_keys).unwrap();
            assert!(!path.exists(), "file should be deleted (delete-if-empty)");
        }

        #[test]
        fn verify_and_warn_when_user_holds_pen() {
            // Owned key present but no marker → user took the pen.
            let dir = crate::tempdir().unwrap();
            let path = write_file(
                &dir,
                "package.json",
                r#"{
  "private": true,
  "workspaces": ["packages/*"],
  "scripts": { "ci": "npm test" }
}"#,
            );
            let owned = vec![
                (kp(&["private"]), Ownership::Author, OwnedValue::Bool(true)),
                (
                    kp(&["workspaces"]),
                    Ownership::Author,
                    OwnedValue::sorted_array(["github/acme/server"]),
                ),
            ];
            let result = merge_activate::<JsonDoc>(&path, &owned).unwrap();
            // Both keys were present without a marker → both deferred.
            assert_eq!(result.deferred.len(), 2);
            assert!(result.authored.is_empty());
            // File unchanged in its owned-key values.
            let content = std::fs::read_to_string(&path).unwrap();
            let v: serde_json::Value = serde_json::from_str(&content).unwrap();
            assert_eq!(v["workspaces"], serde_json::json!(["packages/*"]));
            // No marker was added.
            assert!(v.get("x-repoweave").is_none());
        }

        #[test]
        fn strip_skips_when_marker_absent() {
            // User holds the pen on a hand-written package.json — strip is a
            // no-op (don't destroy what we don't own).
            let dir = crate::tempdir().unwrap();
            let path = write_file(
                &dir,
                "package.json",
                r#"{
  "name": "my-app",
  "private": true,
  "workspaces": ["packages/*"]
}"#,
            );
            let owned_keys = vec![kp(&["private"]), kp(&["workspaces"])];
            strip_deactivate::<JsonDoc>(&path, &owned_keys).unwrap();
            // File untouched.
            let v: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(v["workspaces"], serde_json::json!(["packages/*"]));
            assert_eq!(v["private"], serde_json::json!(true));
        }

        #[test]
        fn object_form_sub_key_merge() {
            // npm object-form `workspaces` — rwv owns `workspaces.packages`,
            // preserves user's `workspaces.nohoist`.
            let dir = crate::tempdir().unwrap();
            let path = write_file(
                &dir,
                "package.json",
                r#"{
  "x-repoweave": { "managed": true },
  "workspaces": {
    "packages": ["old/*"],
    "nohoist": ["**/react-native"]
  }
}"#,
            );
            let owned = vec![(
                kp(&["workspaces"]),
                Ownership::Author,
                OwnedValue::Object(BTreeMap::from([(
                    "packages".to_string(),
                    OwnedValue::sorted_array(["github/acme/web"]),
                )])),
            )];
            merge_activate::<JsonDoc>(&path, &owned).unwrap();
            let v: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(
                v["workspaces"]["packages"],
                serde_json::json!(["github/acme/web"])
            );
            assert_eq!(
                v["workspaces"]["nohoist"],
                serde_json::json!(["**/react-native"]),
                "nohoist must survive sub-key merge"
            );
        }

        #[test]
        fn a_bare_true_is_no_ownership_marker() {
            let dir = crate::tempdir().unwrap();
            let text = r#"{
  "rwv.generated": true,
  "folders": [{"path": ".", "name": "x (primary)"}]
}"#;
            let path = write_file(&dir, "foo.code-workspace", text);
            let owned_keys = vec![kp(&["folders"])];
            strip_deactivate::<JsonDoc<RwvGeneratedMarker>>(&path, &owned_keys).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }

        #[test]
        fn malformed_json_bails() {
            let dir = crate::tempdir().unwrap();
            let path = write_file(&dir, "package.json", "{ not json");
            let owned = vec![(kp(&["private"]), Ownership::Author, OwnedValue::Bool(true))];
            let err = merge_activate::<JsonDoc>(&path, &owned).unwrap_err();
            let msg = format!("{err:#}");
            assert!(
                msg.to_lowercase().contains("json") || msg.contains("package.json"),
                "error must name JSON or the file: {msg}"
            );
        }

        // --- Ownership::DefaultOnly -----------------------------------------

        #[test]
        fn default_only_sets_when_absent() {
            // When the key is absent, DefaultOnly should write the default value.
            let dir = crate::tempdir().unwrap();
            let path = write_file(
                &dir,
                "package.json",
                r#"{
  "x-repoweave": { "managed": true },
  "workspaces": ["github/acme/server"]
}"#,
            );
            let owned = vec![
                (
                    kp(&["workspaces"]),
                    Ownership::Author,
                    OwnedValue::sorted_array(["github/acme/server"]),
                ),
                (
                    kp(&["description"]),
                    Ownership::DefaultOnly,
                    OwnedValue::String("default description".to_string()),
                ),
            ];
            merge_activate::<JsonDoc>(&path, &owned).unwrap();
            let v: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            // DefaultOnly key was absent → written with the default.
            assert_eq!(
                v["description"],
                serde_json::json!("default description"),
                "DefaultOnly key must be set when absent"
            );
        }

        #[test]
        fn default_only_does_not_overwrite_existing() {
            // When the key is present, DefaultOnly must leave the existing value alone.
            let dir = crate::tempdir().unwrap();
            let path = write_file(
                &dir,
                "package.json",
                r#"{
  "x-repoweave": { "managed": true },
  "workspaces": ["github/acme/server"],
  "description": "user's own description"
}"#,
            );
            let owned = vec![
                (
                    kp(&["workspaces"]),
                    Ownership::Author,
                    OwnedValue::sorted_array(["github/acme/server"]),
                ),
                (
                    kp(&["description"]),
                    Ownership::DefaultOnly,
                    OwnedValue::String("default description".to_string()),
                ),
            ];
            merge_activate::<JsonDoc>(&path, &owned).unwrap();
            let v: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            // DefaultOnly key was present → existing value preserved.
            assert_eq!(
                v["description"],
                serde_json::json!("user's own description"),
                "DefaultOnly key must NOT overwrite an existing value"
            );
        }

        #[test]
        fn default_only_not_in_authored_or_deferred() {
            // DefaultOnly keys must not appear in MergeResult.authored or .deferred.
            let dir = crate::tempdir().unwrap();
            let path = write_file(&dir, "package.json", r#"{}"#);
            let owned = vec![
                (
                    kp(&["workspaces"]),
                    Ownership::Author,
                    OwnedValue::sorted_array(["github/acme/server"]),
                ),
                (
                    kp(&["description"]),
                    Ownership::DefaultOnly,
                    OwnedValue::String("default".to_string()),
                ),
            ];
            let result = merge_activate::<JsonDoc>(&path, &owned).unwrap();
            assert_eq!(
                result.authored.len(),
                1,
                "only the Author key must appear in authored"
            );
            assert_eq!(result.authored[0], kp(&["workspaces"]));
            assert!(
                result.deferred.is_empty(),
                "DefaultOnly must not appear in deferred"
            );
        }

        #[test]
        fn default_only_not_stripped_on_deactivate() {
            // strip_deactivate only strips keys passed to it (which should be
            // Author keys). DefaultOnly keys are not passed to strip_deactivate
            // by the caller — they survive deactivation.
            let dir = crate::tempdir().unwrap();
            let path = write_file(
                &dir,
                "package.json",
                r#"{
  "x-repoweave": { "managed": true },
  "workspaces": ["github/acme/server"],
  "description": "user's description"
}"#,
            );
            // Caller passes only Author keys to strip_deactivate.
            let owned_keys = vec![kp(&["workspaces"])];
            strip_deactivate::<JsonDoc>(&path, &owned_keys).unwrap();
            assert!(path.exists(), "file should survive — description present");
            let v: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert!(v.get("workspaces").is_none(), "Author key removed");
            assert_eq!(
                v["description"],
                serde_json::json!("user's description"),
                "DefaultOnly key must survive deactivate"
            );
        }
    }

    // -----------------------------------------------------------------------
    // TomlDoc
    // -----------------------------------------------------------------------

    mod toml {
        use super::*;

        fn write_file(dir: &TempDir, name: &str, content: &str) -> std::path::PathBuf {
            let path = dir.path().join(name);
            std::fs::write(&path, content).unwrap();
            path
        }

        /// A table-valued owned key is marked on the line above its header.
        /// The key's leaf decor would render inside the brackets, as
        /// `[# managed by rwv\nworkspace.package]`.
        #[test]
        fn a_header_table_is_marked_above_its_header_and_still_parses() {
            let dir = crate::tempdir().unwrap();
            let path = write_file(&dir, "Cargo.toml", "[package]\nname = \"root\"\n");

            let owned = vec![(
                kp(&["workspace", "package"]),
                Ownership::Author,
                OwnedValue::Object(BTreeMap::new()),
            )];
            merge_activate::<TomlDoc>(&path, &owned).unwrap();

            let text = std::fs::read_to_string(&path).unwrap();
            let doc = TomlDoc::parse(&text).unwrap_or_else(|e| panic!("{e:#}\n{text}"));
            assert!(
                text.contains("# managed by rwv\n[workspace.package]"),
                "the marker sits on its own line above the header:\n{text}"
            );
            assert!(doc.has_marker(&[kp(&["workspace", "package"])]));

            merge_activate::<TomlDoc>(&path, &owned).unwrap();
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                text,
                "a second pass neither re-marks nor moves the table"
            );

            assert_eq!(
                strip_deactivate::<TomlDoc>(&path, &[kp(&["workspace", "package"])]).unwrap(),
                StripOutcome::Stripped
            );
            let stripped = std::fs::read_to_string(&path).unwrap();
            assert!(
                !stripped.contains("managed by rwv") && !stripped.contains("workspace"),
                "the strip takes the table and its marker:\n{stripped}"
            );
        }

        /// The guard refuses bytes that do not parse and leaves the file as it
        /// was. The construct is the one a key's leaf decor on a header table
        /// produces.
        #[test]
        fn write_parseable_refuses_unparseable_toml_and_keeps_the_old_file() {
            let dir = crate::tempdir().unwrap();
            let before = "[workspace]\nmembers = []\n\n[workspace.package]\n";
            let path = write_file(&dir, "Cargo.toml", before);

            let mut doc: toml_edit::DocumentMut = before.parse().unwrap();
            let workspace = doc["workspace"].as_table_mut().unwrap();
            workspace
                .key_mut("package")
                .unwrap()
                .leaf_decor_mut()
                .set_prefix(TOML_MARKER_PREFIX);
            let broken = doc.to_string();
            assert!(
                broken.contains("[# managed by rwv"),
                "fixture: leaf decor on a header table lands inside the brackets:\n{broken}"
            );

            let err = write_parseable::<TomlDoc>(&path, &broken).unwrap_err();
            assert!(
                format!("{err:#}").contains("does not parse"),
                "the refusal says why: {err:#}"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        }

        /// A document whose serializer emits what its parser rejects.
        struct UnparseableOutput;

        impl ManagedDoc for UnparseableOutput {
            fn parse(text: &str) -> Result<Self> {
                anyhow::ensure!(!text.contains("unparseable"), "rejected");
                Ok(Self)
            }
            fn empty() -> Self {
                Self
            }
            fn has_marker(&self, _: &[KeyPath]) -> bool {
                true
            }
            fn set_marker(&mut self, _: &[KeyPath]) {}
            fn remove_marker(&mut self, _: &[KeyPath]) {}
            fn key_present(&self, _: &KeyPath) -> bool {
                false
            }
            fn set_owned(&mut self, _: &KeyPath, _: &OwnedValue) {}
            fn remove_owned(&mut self, _: &KeyPath) {}
            fn is_empty(&self) -> bool {
                false
            }
            fn serialize(&self) -> Result<String> {
                Ok("unparseable".to_string())
            }
        }

        /// The authoring path writes through the guard: a pass whose output
        /// does not parse is refused and the previous file survives
        /// byte-identical, for activation and strip alike.
        #[test]
        fn authoring_and_strip_refuse_output_that_does_not_parse() {
            let dir = crate::tempdir().unwrap();
            let before = "previous bytes\n";
            let path = write_file(&dir, "managed.file", before);
            let owned = vec![(
                kp(&["k"]),
                Ownership::Author,
                OwnedValue::String("v".to_string()),
            )];

            let err = merge_activate::<UnparseableOutput>(&path, &owned).unwrap_err();
            assert!(format!("{err:#}").contains("refusing to write"), "{err:#}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

            let err = strip_deactivate::<UnparseableOutput>(&path, &[kp(&["k"])]).unwrap_err();
            assert!(format!("{err:#}").contains("refusing to write"), "{err:#}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        }

        const UV_SEED: &str = r#"[project]
name = "acme"
version = "0.1.0"

[tool.black]
line-length = 100
force-exclude = '''
^/vendor/
'''

[tool.ruff.lint]
select = ["E", "F"]
"#;

        #[test]
        fn activate_preserves_foreign_content_and_comments() {
            let dir = crate::tempdir().unwrap();
            let path = write_file(&dir, "pyproject.toml", UV_SEED);

            let owned = vec![(
                kp(&["tool", "uv", "workspace", "members"]),
                Ownership::Author,
                OwnedValue::sorted_array(["github/acme/server", "github/acme/web"]),
            )];
            let result = merge_activate::<TomlDoc>(&path, &owned).unwrap();
            assert_eq!(result.authored.len(), 1);

            let text = std::fs::read_to_string(&path).unwrap();
            // Owned key set.
            assert!(text.contains(r#"members = ["github/acme/server", "github/acme/web"]"#));
            // Marker decor on the owned key.
            assert!(
                text.contains(TOML_MARKER_PREFIX),
                "marker decor must be present: {text}"
            );
            // Foreign content survives byte-stable substrings.
            assert!(text.contains(r#"name = "acme""#));
            assert!(text.contains(r#"line-length = 100"#));
            assert!(
                text.contains("^/vendor/"),
                "literal-string content must survive: {text}"
            );
            assert!(text.contains(r#"select = ["E", "F"]"#));
        }

        #[test]
        fn activate_is_idempotent() {
            let dir = crate::tempdir().unwrap();
            let path = write_file(&dir, "pyproject.toml", UV_SEED);
            let owned = vec![(
                kp(&["tool", "uv", "workspace", "members"]),
                Ownership::Author,
                OwnedValue::sorted_array(["github/acme/server"]),
            )];
            merge_activate::<TomlDoc>(&path, &owned).unwrap();
            let first = std::fs::read_to_string(&path).unwrap();
            merge_activate::<TomlDoc>(&path, &owned).unwrap();
            let second = std::fs::read_to_string(&path).unwrap();
            assert_eq!(first, second);
        }

        #[test]
        fn deactivate_strips_owned_and_preserves_foreign() {
            let dir = crate::tempdir().unwrap();
            // Pre-marked file as if rwv authored.
            let seed = format!(
                "{UV_SEED}\n[tool.uv.workspace]\n{TOML_MARKER_PREFIX}members = [\"github/acme/server\"]\n"
            );
            let path = write_file(&dir, "pyproject.toml", &seed);
            let owned_keys = vec![kp(&["tool", "uv", "workspace", "members"])];
            strip_deactivate::<TomlDoc>(&path, &owned_keys).unwrap();
            assert!(path.exists());
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(!text.contains("members ="), "members removed: {text}");
            assert!(!text.contains(TOML_MARKER_TEXT), "marker removed: {text}");
            // Foreign content survives.
            assert!(text.contains(r#"name = "acme""#));
            assert!(text.contains(r#"line-length = 100"#));
            assert!(text.contains("^/vendor/"));
        }

        #[test]
        fn deactivate_deletes_when_only_owned_present() {
            let dir = crate::tempdir().unwrap();
            let seed = format!(
                "[tool.uv.workspace]\n{TOML_MARKER_PREFIX}members = [\"github/acme/server\"]\n"
            );
            let path = write_file(&dir, "pyproject.toml", &seed);
            let owned_keys = vec![kp(&["tool", "uv", "workspace", "members"])];
            strip_deactivate::<TomlDoc>(&path, &owned_keys).unwrap();
            assert!(!path.exists(), "file should be deleted (delete-if-empty)");
        }

        #[test]
        fn verify_and_warn_when_user_holds_pen() {
            // members present (as a native glob) but no marker.
            let dir = crate::tempdir().unwrap();
            let seed = format!("{UV_SEED}\n[tool.uv.workspace]\nmembers = [\"packages/*\"]\n");
            let path = write_file(&dir, "pyproject.toml", &seed);
            let owned = vec![(
                kp(&["tool", "uv", "workspace", "members"]),
                Ownership::Author,
                OwnedValue::sorted_array(["github/acme/server"]),
            )];
            let result = merge_activate::<TomlDoc>(&path, &owned).unwrap();
            assert_eq!(result.deferred.len(), 1);
            assert!(result.authored.is_empty());
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(
                text.contains(r#"members = ["packages/*"]"#),
                "user's members must be untouched: {text}"
            );
            assert!(
                !text.contains(TOML_MARKER_TEXT),
                "marker must not be applied: {text}"
            );
        }

        #[test]
        fn strip_skips_when_marker_absent() {
            let dir = crate::tempdir().unwrap();
            let seed = format!("{UV_SEED}\n[tool.uv.workspace]\nmembers = [\"packages/*\"]\n");
            let path = write_file(&dir, "pyproject.toml", &seed);
            let owned_keys = vec![kp(&["tool", "uv", "workspace", "members"])];
            strip_deactivate::<TomlDoc>(&path, &owned_keys).unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(
                text.contains(r#"members = ["packages/*"]"#),
                "hand-owned members must survive: {text}"
            );
        }

        #[test]
        fn malformed_toml_bails() {
            let dir = crate::tempdir().unwrap();
            let path = write_file(&dir, "pyproject.toml", "[ not toml");
            let owned = vec![(kp(&["x", "y"]), Ownership::Author, OwnedValue::Bool(true))];
            let err = merge_activate::<TomlDoc>(&path, &owned).unwrap_err();
            let msg = format!("{err:#}");
            assert!(
                msg.to_lowercase().contains("toml") || msg.contains("pyproject.toml"),
                "error must name TOML or the file: {msg}"
            );
        }
    }

    // -----------------------------------------------------------------------
    // YamlDoc
    // -----------------------------------------------------------------------

    mod yaml {
        use super::*;

        fn write_file(dir: &TempDir, name: &str, content: &str) -> std::path::PathBuf {
            let path = dir.path().join(name);
            std::fs::write(&path, content).unwrap();
            path
        }

        const PNPM_SEED: &str = r#"# shared dependency versions
catalog:
  react: ^18.0.0
  react-dom: ^18.0.0

overrides:
  lodash@<4.17.21: '>=4.17.21'
"#;

        #[test]
        fn activate_preserves_foreign_content() {
            let dir = crate::tempdir().unwrap();
            let path = write_file(&dir, "pnpm-workspace.yaml", PNPM_SEED);

            let owned = vec![(
                kp(&["packages"]),
                Ownership::Author,
                OwnedValue::sorted_array(["github/acme/server"]),
            )];
            let result = merge_activate::<YamlDoc>(&path, &owned).unwrap();
            assert_eq!(result.authored.len(), 1);

            let text = std::fs::read_to_string(&path).unwrap();
            assert!(
                text.contains("# shared dependency versions"),
                "comment must survive: {text}"
            );
            assert!(text.contains("catalog:"));
            assert!(text.contains("react: ^18.0.0"));
            assert!(text.contains("overrides:"));
            assert!(
                text.contains(YAML_MARKER_LINE),
                "marker line must be present: {text}"
            );
            assert!(text.contains("- github/acme/server"));
        }

        #[test]
        fn activate_is_idempotent() {
            let dir = crate::tempdir().unwrap();
            let path = write_file(&dir, "pnpm-workspace.yaml", PNPM_SEED);
            let owned = vec![(
                kp(&["packages"]),
                Ownership::Author,
                OwnedValue::sorted_array(["github/acme/server"]),
            )];
            merge_activate::<YamlDoc>(&path, &owned).unwrap();
            let first = std::fs::read_to_string(&path).unwrap();
            merge_activate::<YamlDoc>(&path, &owned).unwrap();
            let second = std::fs::read_to_string(&path).unwrap();
            assert_eq!(first, second);
        }

        #[test]
        fn deactivate_strips_owned_and_preserves_foreign() {
            let dir = crate::tempdir().unwrap();
            let seed =
                format!("{PNPM_SEED}\n{YAML_MARKER_LINE}\npackages:\n  - github/acme/server\n");
            let path = write_file(&dir, "pnpm-workspace.yaml", &seed);
            let owned_keys = vec![kp(&["packages"])];
            strip_deactivate::<YamlDoc>(&path, &owned_keys).unwrap();
            assert!(path.exists());
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(!text.contains(YAML_MARKER_LINE));
            assert!(!text.contains("- github/acme/server"));
            assert!(text.contains("catalog:"));
            assert!(text.contains("react: ^18.0.0"));
            assert!(text.contains("overrides:"));
        }

        #[test]
        fn deactivate_deletes_when_only_owned_present() {
            let dir = crate::tempdir().unwrap();
            let seed = format!(
                "{YAML_MARKER_LINE}\npackages:\n  - github/acme/server\n  - github/acme/web\n"
            );
            let path = write_file(&dir, "pnpm-workspace.yaml", &seed);
            let owned_keys = vec![kp(&["packages"])];
            strip_deactivate::<YamlDoc>(&path, &owned_keys).unwrap();
            assert!(!path.exists(), "file should be deleted (delete-if-empty)");
        }

        #[test]
        fn verify_and_warn_when_user_holds_pen() {
            // packages: present with no marker — user took the pen.
            let seed = "packages:\n  - packages/*\n";
            let dir = crate::tempdir().unwrap();
            let path = write_file(&dir, "pnpm-workspace.yaml", seed);
            let owned = vec![(
                kp(&["packages"]),
                Ownership::Author,
                OwnedValue::sorted_array(["github/acme/server"]),
            )];
            let result = merge_activate::<YamlDoc>(&path, &owned).unwrap();
            assert_eq!(result.deferred.len(), 1);
            assert!(result.authored.is_empty());
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(
                text.contains("- packages/*"),
                "user's packages must be untouched: {text}"
            );
            assert!(
                !text.contains(YAML_MARKER_LINE),
                "marker must not appear: {text}"
            );
        }

        #[test]
        fn content_its_reader_rejects_is_refused_and_the_file_kept() {
            let dir = crate::tempdir().unwrap();
            let path = write_file(&dir, "groups.csv", "kept\n");
            let refused = write_checked(&path, "new\n", |_| anyhow::bail!("does not read"));
            assert!(refused.is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "kept\n");
            write_checked(&path, "new\n", |_| Ok(())).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "new\n");
        }

        fn packages_and_lockfile_dir() -> Vec<(KeyPath, Ownership, OwnedValue)> {
            vec![
                (
                    kp(&["packages"]),
                    Ownership::Author,
                    OwnedValue::sorted_array(["github/acme/server"]),
                ),
                (
                    kp(&["lockfileDir"]),
                    Ownership::Author,
                    OwnedValue::String("projects/app".to_string()),
                ),
            ]
        }

        #[test]
        fn every_owned_key_is_written_as_one_block_under_the_marker() {
            let dir = crate::tempdir().unwrap();
            let seed = format!(
                "{PNPM_SEED}\n{YAML_MARKER_LINE}\npackages:\n  - github/acme/old\n\nhoistPattern:\n  - '*'\n"
            );
            let path = write_file(&dir, "pnpm-workspace.yaml", &seed);

            merge_activate::<YamlDoc>(&path, &packages_and_lockfile_dir()).unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(
                text.contains(&format!(
                    "{YAML_MARKER_LINE}\npackages:\n  - github/acme/server\nlockfileDir: projects/app\n"
                )),
                "{text}"
            );
            assert!(!text.contains("github/acme/old"), "{text}");
            assert!(
                text.contains("catalog:") && text.contains("hoistPattern:"),
                "{text}"
            );

            merge_activate::<YamlDoc>(&path, &packages_and_lockfile_dir()).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "idempotent");

            strip_deactivate::<YamlDoc>(&path, &[kp(&["packages"]), kp(&["lockfileDir"])]).unwrap();
            let stripped = std::fs::read_to_string(&path).unwrap();
            assert!(
                !stripped.contains("lockfileDir")
                    && !stripped.contains("packages:")
                    && !stripped.contains(YAML_MARKER_LINE),
                "{stripped}"
            );
            assert!(stripped.contains("hoistPattern:"), "{stripped}");
        }

        #[test]
        fn a_scalar_yaml_would_misread_is_quoted() {
            let dir = crate::tempdir().unwrap();
            let path = dir.path().join("pnpm-workspace.yaml");
            let owned = vec![(
                kp(&["lockfileDir"]),
                Ownership::Author,
                OwnedValue::String("projects/a: b".to_string()),
            )];
            merge_activate::<YamlDoc>(&path, &owned).unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.contains("lockfileDir: \"projects/a: b\"\n"), "{text}");
        }

        /// One marker covers the file, so an unmarked file holding any owned
        /// key is the user's whole: rwv adds no other owned key beside it.
        #[test]
        fn a_user_held_key_holds_the_pen_on_every_owned_key() {
            let seed = "packages:\n  - packages/*\n";
            let dir = crate::tempdir().unwrap();
            let path = write_file(&dir, "pnpm-workspace.yaml", seed);
            let result = merge_activate::<YamlDoc>(&path, &packages_and_lockfile_dir()).unwrap();
            assert_eq!(result.deferred.len(), 2, "{result:?}");
            assert!(result.authored.is_empty());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), seed);
        }
    }

    // -----------------------------------------------------------------------
    // GoWorkDoc
    // -----------------------------------------------------------------------

    mod go {
        use super::*;

        fn write_file(dir: &TempDir, name: &str, content: &str) -> std::path::PathBuf {
            let path = dir.path().join(name);
            std::fs::write(&path, content).unwrap();
            path
        }

        const GO_SEED: &str = r#"go 1.26

toolchain go1.26.0

godebug default=go1.26

use (
	./old
)

replace example.com/legacy => ./vendor/legacy
"#;

        #[test]
        fn activate_preserves_foreign_content() {
            let dir = crate::tempdir().unwrap();
            let path = write_file(&dir, "go.work", GO_SEED);
            // Seed has a `use` block but no marker → user took the pen.
            // Use a fresh seed with no use-block to test author-from-empty.
            let fresh_seed =
                "go 1.26\n\ntoolchain go1.26.0\n\nreplace example.com/legacy => ./vendor/legacy\n";
            std::fs::write(&path, fresh_seed).unwrap();

            let owned = vec![(
                kp(&["use"]),
                Ownership::Author,
                OwnedValue::sorted_array(["./repoweave", "./some-go-tool"]),
            )];
            let result = merge_activate::<GoWorkDoc>(&path, &owned).unwrap();
            assert_eq!(result.authored.len(), 1);

            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.contains("go 1.26"), "go line preserved: {text}");
            assert!(text.contains("toolchain go1.26.0"));
            assert!(text.contains("replace example.com/legacy"));
            assert!(text.contains(GO_MARKER_LINE), "marker present: {text}");
            assert!(text.contains("./repoweave"));
            assert!(text.contains("./some-go-tool"));
        }

        #[test]
        fn activate_is_idempotent() {
            let dir = crate::tempdir().unwrap();
            let path = write_file(
                &dir,
                "go.work",
                "go 1.26\n\nreplace example.com/legacy => ./vendor/legacy\n",
            );
            let owned = vec![(
                kp(&["use"]),
                Ownership::Author,
                OwnedValue::sorted_array(["./repoweave"]),
            )];
            merge_activate::<GoWorkDoc>(&path, &owned).unwrap();
            let first = std::fs::read_to_string(&path).unwrap();
            merge_activate::<GoWorkDoc>(&path, &owned).unwrap();
            let second = std::fs::read_to_string(&path).unwrap();
            assert_eq!(first, second);
        }

        #[test]
        fn deactivate_strips_use_and_preserves_replace_toolchain() {
            let dir = crate::tempdir().unwrap();
            let seed = format!(
                "go 1.26\n\ntoolchain go1.26.0\n\n{GO_MARKER_LINE}\nuse (\n\t./repoweave\n)\n\nreplace example.com/legacy => ./vendor/legacy\n"
            );
            let path = write_file(&dir, "go.work", &seed);
            let owned_keys = vec![kp(&["use"])];
            strip_deactivate::<GoWorkDoc>(&path, &owned_keys).unwrap();
            assert!(path.exists());
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(!text.contains(GO_MARKER_LINE));
            assert!(!text.contains("./repoweave"));
            assert!(text.contains("go 1.26"), "go line preserved: {text}");
            assert!(text.contains("toolchain go1.26.0"));
            assert!(text.contains("replace example.com/legacy"));
        }

        #[test]
        fn deactivate_deletes_when_only_owned_present() {
            let dir = crate::tempdir().unwrap();
            // Only the marker and use block — no other content. is_empty for
            // GoWorkDoc treats comments as foreign, so we strip and the
            // remaining text must be all-comment-or-blank for delete.
            let seed = format!("{GO_MARKER_LINE}\nuse (\n\t./repoweave\n)\n");
            let path = write_file(&dir, "go.work", &seed);
            let owned_keys = vec![kp(&["use"])];
            strip_deactivate::<GoWorkDoc>(&path, &owned_keys).unwrap();
            assert!(!path.exists(), "file should be deleted (delete-if-empty)");
        }

        #[test]
        fn verify_and_warn_when_user_holds_pen() {
            // `use (...)` present but no marker — user took the pen.
            let dir = crate::tempdir().unwrap();
            let path = write_file(&dir, "go.work", "go 1.26\n\nuse (\n\t./mine\n)\n");
            let owned = vec![(
                kp(&["use"]),
                Ownership::Author,
                OwnedValue::sorted_array(["./repoweave"]),
            )];
            let result = merge_activate::<GoWorkDoc>(&path, &owned).unwrap();
            assert_eq!(result.deferred.len(), 1);
            assert!(result.authored.is_empty());
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(
                text.contains("./mine"),
                "user's use block must be untouched: {text}"
            );
            assert!(!text.contains("./repoweave"));
            assert!(!text.contains(GO_MARKER_LINE));
        }

        #[test]
        fn current_uses_reads_multiline_block() {
            let doc = GoWorkDoc::parse(&format!(
                "go 1.26\n\n{GO_MARKER_LINE}\nuse (\n\t./a\n\t./b\n)\n"
            ))
            .unwrap();
            assert_eq!(
                doc.current_uses(),
                vec!["./a".to_string(), "./b".to_string()]
            );
        }

        #[test]
        fn current_uses_reads_single_line_form() {
            let doc = GoWorkDoc::parse("go 1.26\n\nuse ./solo\n").unwrap();
            assert_eq!(doc.current_uses(), vec!["./solo".to_string()]);
        }

        #[test]
        fn current_uses_empty_without_a_use_block() {
            let doc = GoWorkDoc::parse("go 1.26\n").unwrap();
            assert!(doc.current_uses().is_empty());
        }

        #[test]
        fn ensure_marker_inserts_above_an_unmarked_use_block() {
            let mut doc = GoWorkDoc::parse("go 1.26\n\nuse (\n\t./a\n)\n").unwrap();
            doc.ensure_marker();
            let text = doc.serialize().unwrap();
            assert!(text.contains(GO_MARKER_LINE), "marker inserted: {text}");
            assert!(text.contains("./a"), "use block preserved: {text}");
        }

        #[test]
        fn ensure_marker_is_a_noop_when_already_marked() {
            let seed = format!("go 1.26\n\n{GO_MARKER_LINE}\nuse (\n\t./a\n)\n");
            let mut doc = GoWorkDoc::parse(&seed).unwrap();
            doc.ensure_marker();
            assert_eq!(
                doc.serialize().unwrap(),
                seed,
                "must not double-insert the marker"
            );
        }

        #[test]
        fn ensure_marker_is_a_noop_without_a_use_block() {
            let seed = "go 1.26\n\nreplace example.com/legacy => ./vendor/legacy\n";
            let mut doc = GoWorkDoc::parse(seed).unwrap();
            doc.ensure_marker();
            assert_eq!(
                doc.serialize().unwrap(),
                seed,
                "nothing to attach the marker above"
            );
        }
    }

    // -----------------------------------------------------------------------
    // Shared verify() state machine: Pen / drift_issues / missing_issue
    // -----------------------------------------------------------------------

    mod verify_state_machine {
        use super::*;

        fn p() -> std::path::PathBuf {
            std::path::PathBuf::from("/tmp/Cargo.toml")
        }

        fn s(items: &[&str]) -> Vec<String> {
            items.iter().map(|x| x.to_string()).collect()
        }

        fn remedy<'a>() -> Remedy<'a> {
            Remedy {
                user_held: "Cut over manually",
                drift: "detail",
            }
        }

        #[test]
        fn an_unmarked_owned_key_is_the_operators_pen() {
            let doc = YamlDoc::parse("packages:\n  - a\n").unwrap();
            let owned = [kp(&["packages"])];
            assert_eq!(
                doc.pen(&owned, &kp(&["packages"]), Some(&[])),
                Pen::User,
                "unmarked + key present is USER-HELD whatever the on-disk content"
            );
        }

        #[test]
        fn a_marked_owned_key_is_rwvs_pen_and_carries_the_content_read_back() {
            let doc = YamlDoc::parse("# managed by repoweave\npackages:\n  - a\n").unwrap();
            let owned = [kp(&["packages"])];
            let on_disk = s(&["a"]);
            assert_eq!(
                doc.pen(&owned, &kp(&["packages"]), Some(&on_disk)),
                Pen::Rwv {
                    on_disk: Some(&on_disk)
                }
            );
        }

        #[test]
        fn an_absent_owned_key_is_rwvs_pen() {
            // No marker AND no owned key (a fresh file the merge would author)
            // is not USER-HELD.
            let doc = YamlDoc::parse("catalog:\n  - x\n").unwrap();
            let owned = [kp(&["packages"])];
            assert_eq!(
                doc.pen(&owned, &kp(&["packages"]), None),
                Pen::Rwv { on_disk: None }
            );
        }

        #[test]
        fn a_marker_over_an_absent_key_is_rwvs_pen_in_a_json_document() {
            let doc = JsonDoc::<XRepoweaveMarker>::parse(r#"{"x-repoweave": true}"#).unwrap();
            assert_eq!(
                doc.pen(&[], &kp(&["workspaces"]), None),
                Pen::Rwv { on_disk: None }
            );
        }

        #[test]
        fn user_held_issue_shape() {
            let issues = drift_issues(
                Path::new("/ws"),
                "cargo-workspace",
                &p(),
                Pen::User,
                &[],
                remedy(),
            );
            assert_eq!(issues.len(), 1);
            let i = &issues[0];
            assert_eq!(i.source, IssueSource::integration("cargo-workspace"));
            assert_eq!(i.severity, Severity::Warning);
            assert!(!i.safe_to_fix, "USER-HELD must be safe_to_fix=false");
            assert!(i.message.to_string().contains("present but unmarked"));
            assert!(i.message.to_string().contains("NOT auto-take-over"));
            assert!(i.message.to_string().contains("Cut over manually"));
        }

        #[test]
        fn drift_issue_shape() {
            let issues = drift_issues(
                Path::new("/ws"),
                "npm-workspaces",
                &p(),
                Pen::Rwv {
                    on_disk: Some(&s(&["a"])),
                },
                &s(&["a", "b"]),
                Remedy {
                    user_held: "suffix",
                    drift: "on-disk workspaces content differs from rwv.toml config.",
                },
            );
            assert_eq!(issues.len(), 1);
            let i = &issues[0];
            assert_eq!(i.severity, Severity::Warning);
            assert!(i.safe_to_fix, "DRIFT must be safe_to_fix=true");
            assert!(i.message.to_string().contains("has drift"));
            assert!(i.message.to_string().contains("rwv doctor --fix"));
            assert!(i
                .message
                .to_string()
                .contains("on-disk workspaces content differs"));
        }

        #[test]
        fn clean_returns_no_issue() {
            let issues = drift_issues(
                Path::new("/ws"),
                "uv-workspace",
                &p(),
                Pen::Rwv {
                    on_disk: Some(&s(&["a", "b"])),
                },
                &s(&["a", "b"]),
                remedy(),
            );
            assert!(issues.is_empty(), "CLEAN must return no issue");
        }

        #[test]
        fn absent_on_disk_is_always_drift_even_when_expected_empty() {
            // `None` on_disk (owned key absent) vs empty expected → DRIFT, NOT
            // CLEAN. This is the cargo corner case the Option preserves.
            let issues = drift_issues(
                Path::new("/ws"),
                "cargo-workspace",
                &p(),
                Pen::Rwv { on_disk: None },
                &[],
                remedy(),
            );
            assert_eq!(issues.len(), 1, "absent owned key must be DRIFT");
            assert!(issues[0].message.to_string().contains("has drift"));
        }

        #[test]
        fn sort_and_dedup_normalizes_both_sides() {
            // Differently-ordered + duplicated on-disk vs expected must be CLEAN
            // — no false DRIFT (the pnpm dedup fix, now structural).
            let issues = drift_issues(
                Path::new("/ws"),
                "pnpm-workspaces",
                &p(),
                Pen::Rwv {
                    on_disk: Some(&s(&["b", "a", "a"])),
                },
                &s(&["a", "b", "b"]),
                remedy(),
            );
            assert!(
                issues.is_empty(),
                "sorted+deduped equal sets must be CLEAN, got: {issues:?}"
            );
        }

        #[test]
        fn missing_issue_shape() {
            let i = missing_issue(Path::new("/ws"), "go-work", &p());
            assert_eq!(i.source, IssueSource::integration("go-work"));
            assert_eq!(i.severity, Severity::Warning);
            assert!(i.safe_to_fix, "MISSING must be safe_to_fix=true");
            assert!(i.message.to_string().contains("managed file missing"));
            assert!(i.message.to_string().contains("rwv doctor --fix"));
        }

        fn write(dir: &TempDir, text: &str) -> std::path::PathBuf {
            let path = dir.path().join("Cargo.toml");
            std::fs::write(&path, text).unwrap();
            path
        }

        fn orphaned(path: &Path) -> Vec<Issue> {
            orphaned_region_issues::<TomlDoc>(
                Path::new("/ws"),
                "cargo-workspace",
                path,
                &[keypath(["workspace", "members"])],
                "detail",
            )
        }

        #[test]
        fn orphaned_marked_region_is_fixable_drift() {
            let tmp = crate::tempdir().unwrap();
            let path = write(&tmp, "[workspace]\n# managed by rwv\nmembers = [\"a\"]\n");
            let issues = orphaned(&path);
            assert_eq!(issues.len(), 1, "expected one finding, got: {issues:?}");
            assert_eq!(issues[0].kind, IssueKind::ManagedFileDrift);
            assert!(
                issues[0].safe_to_fix,
                "the strip is the fix, so the finding must route to --fix"
            );
            assert!(issues[0].message.to_string().contains("rwv doctor --fix"));
        }

        #[test]
        fn orphaned_unmarked_region_is_silent() {
            let tmp = crate::tempdir().unwrap();
            let path = write(&tmp, "[workspace]\nmembers = [\"a\"]\n");
            assert!(
                orphaned(&path).is_empty(),
                "an unmarked region is the user's; with no members there is \
                 nothing to cut over to either"
            );
        }

        #[test]
        fn orphaned_malformed_file_is_silent() {
            let tmp = crate::tempdir().unwrap();
            let path = write(&tmp, "[workspace\nmembers = ");
            assert!(
                orphaned(&path).is_empty(),
                "a file rwv cannot parse is one it cannot prove it owns"
            );
        }

        #[test]
        fn orphaned_absent_file_is_silent() {
            let tmp = crate::tempdir().unwrap();
            assert!(orphaned(&tmp.path().join("Cargo.toml")).is_empty());
        }
    }
}
