//! rwv's part of `go.work`: the `use (...)` block is
//! [`Ownership::Author`]'s, the `go <version>` line [`Ownership::DefaultOnly`]'s,
//! and every other directive survives byte for byte. It is edited as text and
//! never through the `go` tool, whose edits raise the go line to what the
//! members ask for or stamp it with the version installed here.

use crate::integration::{
    Integration, IntegrationContext, Issue, MemberIncompatibility, Observed, OwnedPath,
    SurfacedFile,
};
use crate::integrations::merge::{
    drift_issues, holds_owned_region, keypath, merge_activate, missing_issue,
    orphaned_region_issues, strip_deactivate, GoWorkDoc, KeyPath, ManagedDoc, OwnedValue,
    Ownership, Remedy,
};
use crate::manifest::GoWorkConfig;
use anyhow::Context;
use std::path::Path;

pub struct GoWork;

impl Integration for GoWork {
    fn name(&self) -> &str {
        "go-work"
    }

    fn settings_schema(&self) -> crate::integration::SettingsSchema {
        crate::integration::SettingsSchema::of::<GoWorkConfig>()
    }

    fn default_enabled(&self) -> bool {
        true
    }

    fn detection_manifests(&self) -> &[&str] {
        &["go.mod"]
    }

    fn activate(&self, ctx: &IntegrationContext) -> anyhow::Result<Vec<Issue>> {
        let cfg: GoWorkConfig = match ctx.settings_or_issue(self.name()) {
            Ok(cfg) => cfg,
            Err(issue) => return Ok(vec![issue]),
        };

        let paths = ctx.detect_repos_with_manifest("go.mod");
        // The authored `use` block is a function of the manifest alone.
        // Returning early instead would make it a function of history too: the
        // last member's path stays behind, in a marked key rwv still owns and
        // would no longer author.
        if paths.is_empty() {
            Self::strip_managed_region(ctx.output_dir())?;
            return Ok(Vec::new());
        }

        let go_work_path = ctx.output_dir().join("go.work");

        if go_work_path.exists() {
            let text = std::fs::read_to_string(&go_work_path).with_context(|| {
                format!("reading {} for ownership check", go_work_path.display())
            })?;
            let doc = GoWorkDoc::parse(&text).with_context(|| {
                format!("parsing {} for ownership check", go_work_path.display())
            })?;
            let owned_keys = Self::owned_keys();
            if !doc.has_marker(&owned_keys) && doc.key_present(&keypath(["use"])) {
                return Ok(Vec::new());
            }
        }

        let go_version_override: Option<String> = cfg
            .go_version
            .clone()
            .or_else(|| max_go_version(&paths, ctx.workspace_root()));

        author_uses(&go_work_path, &paths, go_version_override.as_deref())?;
        Ok(Vec::new())
    }

    fn deactivate(&self, root: &Path) -> anyhow::Result<()> {
        Self::strip_managed_region(root)
    }

    fn check(&self, ctx: &IntegrationContext) -> anyhow::Result<Vec<Issue>> {
        if let Err(issue) = ctx.settings_or_issue::<GoWorkConfig>(self.name()) {
            return Ok(vec![issue]);
        }

        Ok(Vec::new())
    }

    /// Content-correct check (Axis-2) for `go.work`.
    ///
    /// States mirrored from cargo-workspace:
    ///
    /// - **MISSING** (`safe_to_fix=true`): file absent but repos detected.
    /// - **USER-HELD** (`safe_to_fix=false`): file present, has a `use (...)` block,
    ///   but NO `// managed by repoweave` marker.
    /// - **DRIFT** (`safe_to_fix=true`): marker present but `use` entries diverge
    ///   from what the current config would generate.
    /// - **CLEAN**: marker present and content matches.
    fn verify(&self, ctx: &IntegrationContext) -> anyhow::Result<Vec<Issue>> {
        use crate::integrations::merge::ManagedDoc;

        if let Err(issue) = ctx.settings_or_issue::<GoWorkConfig>(self.name()) {
            return Ok(vec![issue]);
        }

        let repo_paths = ctx.detect_repos_with_manifest("go.mod");
        if repo_paths.is_empty() {
            return Ok(orphaned_region_issues::<GoWorkDoc>(
                ctx.workspace_root(),
                self.name(),
                &ctx.output_dir().join("go.work"),
                &Self::owned_keys(),
                "rwv.toml declares no go members, so the use block no longer \
                 belongs to rwv.",
            ));
        }

        let path = ctx.output_dir().join("go.work");

        // ── MISSING ────────────────────────────────────────────────────────
        if !path.exists() {
            return Ok(vec![missing_issue(
                ctx.workspace_root(),
                self.name(),
                &path,
            )]);
        }

        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {} for verify", path.display()))?;
        let doc = GoWorkDoc::parse(&text)
            .with_context(|| format!("parsing {} for verify", path.display()))?;

        // Only `use` (Ownership::Author) is checked for drift here. `go` is
        // Ownership::DefaultOnly: once present, any on-disk value is CLEAN by
        // contract — activate() never overwrites an existing go-line, so
        // flagging its value as drift would report a finding `--fix` cannot
        // actually resolve. Same exclusion cargo-workspace applies to its
        // DefaultOnly `resolver` key.
        //
        // Compare on-disk `use` entries against what activate() would write
        // (`./<repo-path>` entries). The shared helper sorts + dedups both
        // sides before comparing and dispatches USER-HELD → DRIFT → CLEAN.
        let expected: Vec<String> = repo_paths.iter().map(|p| format!("./{}", p)).collect();
        let on_disk = read_current_uses_from_file(&path)?;

        Ok(drift_issues(
            ctx.workspace_root(),
            self.name(),
            &path,
            doc.pen(&Self::owned_keys(), &keypath(["use"]), Some(&on_disk)),
            &expected,
            Remedy {
                user_held: "Cut over manually or add the '// managed by repoweave' marker",
                drift: "on-disk use entries differ from rwv.toml config.",
            },
        ))
    }

    /// The go-work member-incompatibility predicate: the on-disk go directive
    /// is **below** the strongest `go` requirement across the members' `go.mod`
    /// files.
    ///
    /// A hard predicate in the sense
    /// [`Integration::member_incompatibility`]
    /// requires: it reads the members' `go.mod` files and the managed `go.work`
    /// and nothing else, and the consequence needs no interpretation — a member
    /// requiring `go 1.21` or above makes the go toolchain refuse to build a
    /// workspace whose go.work asks for less. Below `1.21`, measured directly:
    /// `go build` exits 0 against a go.work pinned under the requirement
    /// (`go.work 1.12`, member `1.15`) — the go-line was advisory before the
    /// toolchain started enforcing it, so there is no consequence to report.
    ///
    /// Not the same question as [`Self::verify`]: the go-line is
    /// `Ownership::DefaultOnly`, so a divergence from rwv's computed default
    /// stays CLEAN there and always will. This reports the orthogonal fact that
    /// the value the operator holds does not build.
    ///
    /// Silent (returns `None`) when:
    /// - no member declares a `go.mod` — nothing to require;
    /// - `go.work` has no go-line — with no pin on disk there is no choice to
    ///   be incompatible with;
    /// - either side is unparseable — the category states facts or nothing;
    /// - the on-disk version is at or above the requirement;
    /// - the requirement itself is below `1.21` — the toolchain does not
    ///   enforce it, whatever the on-disk pin says.
    ///
    /// Comparison includes the patch component (absent reads as `0`), so
    /// `go 1.26` against a member's `go 1.26.1` is a breach and `go 1.9`
    /// against `go 1.21` is a breach — the latter being the case a string
    /// compare would get backwards.
    fn member_incompatibility(
        &self,
        ctx: &IntegrationContext,
    ) -> anyhow::Result<Option<MemberIncompatibility>> {
        let repo_paths = ctx.detect_repos_with_manifest("go.mod");
        if repo_paths.is_empty() {
            return Ok(None);
        }

        let path = ctx.output_dir().join("go.work");
        let Some(on_disk_raw) = read_go_directive_from_file(&path) else {
            return Ok(None);
        };
        let Some(on_disk) = parse_go_version(&on_disk_raw) else {
            return Ok(None);
        };
        let Some((required, required_raw, required_member)) =
            max_member_go_requirement(&repo_paths, ctx.workspace_root())
        else {
            return Ok(None);
        };

        if on_disk >= required {
            return Ok(None);
        }

        if required < GO_ENFORCES_WORKSPACE_CONSISTENCY_FROM {
            return Ok(None);
        }

        Ok(Some(MemberIncompatibility::new(
            self,
            &path,
            Observed {
                key: "go",
                on_disk: &on_disk_raw,
                required: &required_raw,
                required_by: &format!("{required_member}/go.mod"),
            },
        )))
    }

    /// `go.work`'s marked `use` block, and nothing else: the go tool writes
    /// `go.work.sum` and rwv has never authored a byte of one, so it is
    /// surfaced without ever being owned here.
    fn owned_paths_on_disk(&self, ctx: &IntegrationContext) -> Vec<OwnedPath> {
        if holds_owned_region::<GoWorkDoc>(&ctx.output_dir().join("go.work"), &Self::owned_keys()) {
            vec![OwnedPath::MarkedRegion("go.work".to_string())]
        } else {
            vec![]
        }
    }

    fn generated_files(&self, ctx: &IntegrationContext) -> Vec<SurfacedFile> {
        if ctx.detect_repos_with_manifest("go.mod").is_empty() {
            return vec![];
        }
        vec![SurfacedFile::written_through_link("go.work.sum")]
    }

    fn managed_files(&self, ctx: &IntegrationContext) -> Vec<SurfacedFile> {
        if ctx.detect_repos_with_manifest("go.mod").is_empty() {
            return vec![];
        }
        vec![SurfacedFile::written_at_source("go.work")]
    }
}

impl GoWork {
    /// The `go.work` keys rwv authors. `go` is deliberately absent: it is
    /// `Ownership::DefaultOnly`, so an operator's value must survive a strip.
    fn owned_keys() -> Vec<KeyPath> {
        vec![keypath(["use"])]
    }

    /// Remove rwv's `use` block from the `go.work` under `root`, leaving
    /// user-authored content untouched.
    ///
    /// Both callers reach this from the same premise — rwv has no `use` block to
    /// author — and they differ only in why: the project is going away, or its
    /// Go membership emptied. Marker-gated and idempotent, so it is safe over an
    /// absent file and over one the user holds the pen on.
    fn strip_managed_region(root: &Path) -> anyhow::Result<()> {
        strip_deactivate::<GoWorkDoc>(&root.join("go.work"), &Self::owned_keys())?;
        Ok(())
    }
}

/// Read the current `use` paths from go.work using [`GoWorkDoc::current_uses`].
fn read_current_uses_from_file(path: &Path) -> anyhow::Result<Vec<String>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading {} for its use entries", path.display()))?;
    let doc = GoWorkDoc::parse(&text)
        .with_context(|| format!("parsing {} for its use entries", path.display()))?;
    Ok(doc.current_uses())
}

fn author_uses(
    go_work_path: &Path,
    new_paths: &[impl AsRef<str>],
    go_version_default: Option<&str>,
) -> anyhow::Result<()> {
    // Build owned keys.
    // ["use"] is always Author-owned.
    // ["go"] is DefaultOnly — rwv provides a default (from config or
    // max_go_version) but never overwrites an existing go-line. This
    // preserves "go 1.26" in an existing file even when config.go_version
    // is None (fixing the C11 downgrade bug without a is_some() guard).
    let use_items: Vec<String> = new_paths
        .iter()
        .map(|p| format!("./{}", p.as_ref()))
        .collect();

    let mut owned: Vec<(Vec<String>, Ownership, OwnedValue)> = vec![(
        keypath(["use"]),
        Ownership::Author,
        OwnedValue::sorted_array(use_items),
    )];

    if let Some(ver) = go_version_default {
        owned.push((
            keypath(["go"]),
            Ownership::DefaultOnly,
            OwnedValue::String(ver.to_string()),
        ));
    }

    merge_activate::<GoWorkDoc>(go_work_path, &owned)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Go-version reading and comparison
//
// One parser feeds three consumers: the DefaultOnly seed value
// (`max_go_version`), the incompatibility predicate's requirement side
// (`max_member_go_requirement`), and its on-disk side
// (`read_go_directive_from_file`). Ordering is on the parsed tuple, never on
// the string — `1.9` is BELOW `1.21`, which a lexicographic compare gets
// backwards.
// ---------------------------------------------------------------------------

/// A go language version as `(major, minor, patch)`, with an absent patch
/// component read as `0` (`1.26` and `1.26.0` are the same requirement).
type GoVersion = (u64, u64, u64);

/// The oldest member requirement the go toolchain actually enforces against
/// `go.work`. Measured directly with `go build` (go1.25 toolchain): a member
/// requiring `go 1.21` or above fails the build when go.work's go-line is
/// lower, with an explicit "requires go >= …" error; a member requiring less
/// builds regardless of what go.work's go-line says. The cutoff tracks the
/// member's own requirement, not go.work's on-disk value — a go.work pinned
/// at `1.12` still fails against a member requiring `1.25`.
const GO_ENFORCES_WORKSPACE_CONSISTENCY_FROM: GoVersion = (1, 21, 0);

/// Parse a go-directive value (`1.26`, `1.26.3`) into comparable components.
/// Returns `None` for anything without at least `<major>.<minor>` numerics —
/// an unparseable directive is simply not a fact this module states anything
/// about.
fn parse_go_version(raw: &str) -> Option<GoVersion> {
    let parts: Vec<&str> = raw.trim().splitn(3, '.').collect();
    if parts.len() < 2 {
        return None;
    }
    let maj = parts[0].parse::<u64>().ok()?;
    let min = parts[1].parse::<u64>().ok()?;
    // Third component is optional and may carry a pre-release suffix
    // (`1.26.0-rc1`); take the leading digits and ignore the rest.
    let patch = parts
        .get(2)
        .map(|p| {
            let digits: String = p.chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse::<u64>().unwrap_or(0)
        })
        .unwrap_or(0);
    Some((maj, min, patch))
}

/// Read the `go <version>` directive value from a go.work / go.mod file's text.
///
/// Uses the same line rule as [`GoWorkDoc`]'s go-line locator (`go ` followed
/// by a digit), so the reader and the writer agree on what the go-line is.
/// Returns the raw value token, trailing comments stripped.
fn go_directive_in(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let trimmed = line.trim();
        if trimmed.starts_with("go ") && trimmed.chars().nth(3).is_some_and(|c| c.is_ascii_digit())
        {
            trimmed[3..].split_whitespace().next().map(str::to_string)
        } else {
            None
        }
    })
}

/// Read the go-directive value from `path`. `None` when the file is absent,
/// unreadable, or carries no go-line.
fn read_go_directive_from_file(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    go_directive_in(&text)
}

/// The strongest go version the members require: `(parsed, raw value, member
/// repo path)`. Ties keep the first member in `paths` order (the detection list
/// is sorted, so the result is deterministic).
fn max_member_go_requirement(
    paths: &[impl AsRef<str>],
    workspace_root: &Path,
) -> Option<(GoVersion, String, String)> {
    let mut max: Option<(GoVersion, String, String)> = None;
    for p in paths {
        let go_mod = workspace_root.join(p.as_ref()).join("go.mod");
        let Ok(content) = std::fs::read_to_string(go_mod) else {
            continue;
        };
        let Some(raw) = go_directive_in(&content) else {
            continue;
        };
        let Some(parsed) = parse_go_version(&raw) else {
            continue;
        };
        if max.as_ref().is_none_or(|(m, _, _)| parsed > *m) {
            max = Some((parsed, raw, p.as_ref().to_string()));
        }
    }
    max
}

// ---------------------------------------------------------------------------
// max_go_version — read go <version> from each go.mod, return the maximum.
// Used only when config.go_version is None and we need a version for the
// `go work edit -go=<v>` primary path call.
// ---------------------------------------------------------------------------

fn max_go_version(paths: &[impl AsRef<str>], workspace_root: &Path) -> Option<String> {
    max_member_go_requirement(paths, workspace_root)
        .map(|((maj, min, _), _, _)| format!("{maj}.{min}"))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integration::IntegrationContextBase;
    use crate::integration::{IssueKind, IssueSource};
    use crate::manifest::{Manifest, ProjectName, Role};
    use crate::workspace::WorkspaceSession;
    use std::collections::HashMap;

    fn make_manifest_local(repos: Vec<(&str, Role)>) -> Manifest {
        let mut manifest_toml = String::from("[repositories]\n");
        for (path, role) in &repos {
            let last = path.split('/').next_back().unwrap();
            manifest_toml.push_str(&format!(
                "[repositories.\"{path}\"]\ntype = \"git\"\nurl = \"https://github.com/test/{last}.git\"\nbranch = \"main\"\nrole = \"{}\"\n",
                role
            ));
        }
        Manifest::from_toml_str(&manifest_toml).unwrap()
    }

    fn touch(root: &Path, rel: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }

    fn write_file(root: &Path, rel: &str, content: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    use crate::manifest::IntegrationConfig;

    // -----------------------------------------------------------------------
    // Scenario 1: Adding a repo preserves a hand-authored `replace` + comment;
    //             `go 1.26` UNCHANGED (config None).
    // -----------------------------------------------------------------------

    #[test]
    fn scenario1_adding_repo_preserves_replace_and_go_version() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let project_dir = root.join("projects/test-project");
        std::fs::create_dir_all(root.join("projects/test-project")).unwrap();

        // Pre-existing go.work with replace directive (no marker — no use block yet).
        let seed = "go 1.26\n\n// pin local fork of legacy\nreplace example.com/legacy => ./vendor/legacy\n";
        write_file(&project_dir, "go.work", seed);

        // Two repos with go.mod files.
        touch(root, "github/test/repoweave/go.mod");
        touch(root, "github/test/some-go-tool/go.mod");

        let manifest = make_manifest_local(vec![
            ("github/test/repoweave", Role::Owned),
            ("github/test/some-go-tool", Role::Owned),
        ]);
        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::default(); // go_version = None
        let cache = HashMap::new();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &manifest);

        let integration = GoWork;
        integration.activate(&ctx).unwrap();

        let text = std::fs::read_to_string(project_dir.join("go.work")).unwrap();

        // use block has both repos.
        assert!(
            text.contains("./github/test/repoweave"),
            "use entry missing: {text}"
        );
        assert!(
            text.contains("./github/test/some-go-tool"),
            "use entry missing: {text}"
        );

        // go 1.26 UNCHANGED (config None → no go-line write).
        assert!(
            text.contains("go 1.26"),
            "go 1.26 must be preserved: {text}"
        );
        assert!(
            !text.contains("go 1.21"),
            "must not downgrade to 1.21: {text}"
        );

        // replace block and comment survive.
        assert!(
            text.contains("replace example.com/legacy"),
            "replace must survive: {text}"
        );
        assert!(
            text.contains("// pin local fork"),
            "comment must survive: {text}"
        );

        // Ownership marker is present.
        assert!(
            text.contains("// managed by repoweave"),
            "marker must be present: {text}"
        );
    }

    // -----------------------------------------------------------------------
    // Scenario 2: Removing a repo strips its use entry; toolchain + godebug +
    //             `go 1.26` survive.
    // -----------------------------------------------------------------------

    #[test]
    fn scenario2_removing_repo_keeps_toolchain_and_godebug() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let project_dir = root.join("projects/test-project");
        std::fs::create_dir_all(root.join("projects/test-project")).unwrap();

        // Pre-existing go.work with three entries under the marker.
        let seed = concat!(
            "go 1.26\n\n",
            "toolchain go1.26.0\n\n",
            "godebug default=go1.26\n\n",
            "// managed by repoweave\n",
            "use (\n",
            "\t./github/test/repoweave\n",
            "\t./github/test/some-go-tool\n",
            "\t./github/test/another-module\n",
            ")\n"
        );
        write_file(&project_dir, "go.work", seed);

        // Only two repos remain in the manifest (another-module removed).
        touch(root, "github/test/repoweave/go.mod");
        touch(root, "github/test/some-go-tool/go.mod");

        let manifest = make_manifest_local(vec![
            ("github/test/repoweave", Role::Owned),
            ("github/test/some-go-tool", Role::Owned),
        ]);
        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::default();
        let cache = HashMap::new();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &manifest);

        let integration = GoWork;
        integration.activate(&ctx).unwrap();

        let text = std::fs::read_to_string(project_dir.join("go.work")).unwrap();

        // Removed entry is gone.
        assert!(
            !text.contains("another-module"),
            "removed entry must be gone: {text}"
        );

        // Remaining entries present.
        assert!(
            text.contains("./github/test/repoweave"),
            "repoweave must remain: {text}"
        );
        assert!(
            text.contains("./github/test/some-go-tool"),
            "some-go-tool must remain: {text}"
        );

        // toolchain, godebug, go 1.26 survive.
        assert!(
            text.contains("toolchain go1.26.0"),
            "toolchain must survive: {text}"
        );
        assert!(
            text.contains("godebug default=go1.26"),
            "godebug must survive: {text}"
        );
        assert!(text.contains("go 1.26"), "go 1.26 must survive: {text}");
    }

    // -----------------------------------------------------------------------
    // Scenario 3: Deactivate strips the use set but keeps replace + go 1.26.
    // -----------------------------------------------------------------------

    #[test]
    fn scenario3_deactivate_strips_use_keeps_replace() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();

        let seed = concat!(
            "go 1.26\n\n",
            "// managed by repoweave\n",
            "use (\n",
            "\t./github/test/repoweave\n",
            "\t./github/test/some-go-tool\n",
            ")\n\n",
            "replace example.com/foo => ../foo\n"
        );
        write_file(root, "go.work", seed);

        let integration = GoWork;
        integration.deactivate(root).unwrap();

        // File still exists — replace + go line are user content.
        assert!(
            root.join("go.work").exists(),
            "file must survive (user content present)"
        );

        let text = std::fs::read_to_string(root.join("go.work")).unwrap();

        // use block gone.
        assert!(
            !text.contains("./github/test/repoweave"),
            "use entry must be stripped: {text}"
        );
        assert!(
            !text.contains("use ("),
            "use block must be stripped: {text}"
        );

        // Marker gone.
        assert!(
            !text.contains("// managed by repoweave"),
            "marker must be stripped: {text}"
        );

        // go 1.26 and replace survive.
        assert!(text.contains("go 1.26"), "go 1.26 must survive: {text}");
        assert!(
            text.contains("replace example.com/foo"),
            "replace must survive: {text}"
        );
    }

    // -----------------------------------------------------------------------
    // Scenario 4: Deactivate deletes when only rwv content remained.
    // -----------------------------------------------------------------------

    #[test]
    fn scenario4_deactivate_deletes_when_only_rwv_content() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();

        // go 1.26 + use block only (no replace/godebug/toolchain).
        // After stripping use, the remaining content is just `go 1.26` which
        // GoWorkDoc::is_empty() considers "empty enough" (only go/toolchain/
        // blank/comment lines remain).
        let seed = concat!(
            "go 1.26\n\n",
            "// managed by repoweave\n",
            "use (\n",
            "\t./github/test/repoweave\n",
            ")\n"
        );
        write_file(root, "go.work", seed);

        let integration = GoWork;
        integration.deactivate(root).unwrap();

        assert!(
            !root.join("go.work").exists(),
            "file must be deleted (delete-if-empty)"
        );
    }

    // -----------------------------------------------------------------------
    // Guard: deactivate with no marker is a no-op (user holds the pen).
    // -----------------------------------------------------------------------

    #[test]
    fn deactivate_no_marker_is_noop() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();

        // Hand-written go.work with no marker.
        let seed = "go 1.26\n\nuse (\n\t./mine\n)\n";
        write_file(root, "go.work", seed);

        let integration = GoWork;
        integration.deactivate(root).unwrap();

        // File untouched.
        assert!(
            root.join("go.work").exists(),
            "hand-owned file must survive"
        );
        let text = std::fs::read_to_string(root.join("go.work")).unwrap();
        assert!(
            text.contains("./mine"),
            "user use entry must survive: {text}"
        );
    }

    // -----------------------------------------------------------------------
    // USER-HELD: activate() must not clobber a user-held go.work;
    //            verify() must surface it as a structured Issue (safe_to_fix=false).
    // -----------------------------------------------------------------------

    #[test]
    fn user_held_activate_noop_and_verify_returns_issue() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let project_dir = root.join("projects/test-project");
        std::fs::create_dir_all(root.join("projects/test-project")).unwrap();

        // Hand-written go.work: use block present but NO managed-by marker.
        let seed = "go 1.26\n\nuse (\n\t./mine\n)\n";
        write_file(&project_dir, "go.work", seed);

        // A repo with a go.mod so activate() and verify() detect repos.
        touch(root, "github/test/repoweave/go.mod");

        let manifest = make_manifest_local(vec![("github/test/repoweave", Role::Owned)]);
        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::default();
        let cache = HashMap::new();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &manifest);

        let integration = GoWork;

        // activate() must return Ok(()) without touching the file.
        integration.activate(&ctx).unwrap();
        let text_after = std::fs::read_to_string(project_dir.join("go.work")).unwrap();
        assert_eq!(
            text_after, seed,
            "activate() must not mutate a user-held go.work"
        );

        // verify() must return a single USER-HELD Issue with safe_to_fix=false.
        let issues = integration.verify(&ctx).unwrap();
        assert_eq!(
            issues.len(),
            1,
            "expected exactly one USER-HELD issue: {issues:?}"
        );
        let issue = &issues[0];
        assert!(
            !issue.safe_to_fix,
            "USER-HELD issue must have safe_to_fix=false: {issue:?}"
        );
        assert!(
            issue.message.to_string().contains("unmarked")
                || issue.message.to_string().contains("user content"),
            "issue message should describe the USER-HELD condition: {}",
            issue.message
        );
    }

    // -----------------------------------------------------------------------
    // Guard: go_version in config writes the go line.
    // -----------------------------------------------------------------------

    #[test]
    fn go_version_config_writes_go_line() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let project_dir = root.join("projects/test-project");
        std::fs::create_dir_all(root.join("projects/test-project")).unwrap();

        // No existing go.work.
        touch(root, "github/test/repoweave/go.mod");

        let manifest = make_manifest_local(vec![("github/test/repoweave", Role::Owned)]);
        let project = ProjectName::new("test-project").unwrap();
        // Set go_version explicitly in config.
        let config = IntegrationConfig::from_toml("go-version = \"1.23\"");
        let cache = HashMap::new();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &manifest);

        let integration = GoWork;
        integration.activate(&ctx).unwrap();

        let text = std::fs::read_to_string(project_dir.join("go.work")).unwrap();
        assert!(
            text.contains("go 1.23"),
            "config go-version must be written: {text}"
        );
    }

    // -----------------------------------------------------------------------
    // A go-version that is not a string is a malformed-settings finding from
    // every hook that could act on it, and activate authors nothing.
    // -----------------------------------------------------------------------

    fn go_version_that_is_not_a_string(
        hook: impl FnOnce(&IntegrationContext) -> anyhow::Result<Vec<Issue>>,
    ) -> (Vec<Issue>, bool) {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let project_dir = root.join("projects/test-project");
        std::fs::create_dir_all(root.join("projects/test-project")).unwrap();
        touch(root, "github/test/repoweave/go.mod");

        let manifest = make_manifest_local(vec![("github/test/repoweave", Role::Owned)]);
        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::from_toml("go-version = 122");
        let cache = HashMap::new();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &manifest);

        let issues = hook(&ctx).unwrap();
        (issues, project_dir.join("go.work").exists())
    }

    fn assert_one_malformed_go_version(issues: &[Issue]) {
        let [issue] = issues else {
            panic!("expected one finding, got {issues:?}");
        };
        assert_eq!(issue.kind, IssueKind::MalformedSettings);
        assert_eq!(issue.source, IssueSource::integration("go-work"));
        assert!(
            issue.message.to_string().contains("go-version"),
            "the finding names the key: {}",
            issue.message
        );
    }

    #[test]
    fn activate_reports_a_go_version_that_is_not_a_string_and_authors_nothing() {
        let (issues, authored) = go_version_that_is_not_a_string(|ctx| GoWork.activate(ctx));
        assert_one_malformed_go_version(&issues);
        assert!(!authored, "go.work must not be authored");
    }

    #[test]
    fn check_reports_a_go_version_that_is_not_a_string() {
        let (issues, _) = go_version_that_is_not_a_string(|ctx| GoWork.check(ctx));
        assert_one_malformed_go_version(&issues);
    }

    #[test]
    fn verify_reports_a_go_version_that_is_not_a_string_rather_than_a_missing_file() {
        let (issues, _) = go_version_that_is_not_a_string(|ctx| GoWork.verify(ctx));
        assert_one_malformed_go_version(&issues);
    }

    // -----------------------------------------------------------------------
    // Regression — no-downgrade (C11 scenario):
    //   existing go.work has `go 1.26`, config.go_version is None,
    //   but max_go_version computes 1.24 from member go.mod files.
    //   After activate, `go 1.26` must be preserved (DefaultOnly never
    //   overwrites an existing value).
    // -----------------------------------------------------------------------

    #[test]
    fn regression_no_downgrade_defaultonly_preserves_existing_go_line() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let project_dir = root.join("projects/test-project");
        std::fs::create_dir_all(root.join("projects/test-project")).unwrap();

        // Existing go.work with go 1.26.
        let seed = concat!(
            "go 1.26\n\n",
            "// managed by repoweave\n",
            "use (\n",
            "\t./github/test/repoweave\n",
            ")\n"
        );
        write_file(&project_dir, "go.work", seed);

        // Member go.mod with go 1.24 — lower than the existing 1.26.
        write_file(
            root,
            "github/test/repoweave/go.mod",
            "module example.com/repoweave\n\ngo 1.24\n",
        );

        let manifest = make_manifest_local(vec![("github/test/repoweave", Role::Owned)]);
        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::default(); // go_version = None
        let cache = HashMap::new();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &manifest);

        let integration = GoWork;
        integration.activate(&ctx).unwrap();

        let text = std::fs::read_to_string(project_dir.join("go.work")).unwrap();

        // go 1.26 must be preserved — DefaultOnly never overwrites.
        assert!(
            text.contains("go 1.26"),
            "go 1.26 must be preserved (DefaultOnly): {text}"
        );
        assert!(
            !text.contains("go 1.24"),
            "must not downgrade to 1.24 (from max_go_version): {text}"
        );
        assert!(
            !text.contains("go 1.21"),
            "must not downgrade to 1.21: {text}"
        );
    }

    fn activate_in(root: &Path) {
        let manifest = make_manifest_local(vec![("github/test/repoweave", Role::Owned)]);
        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::default(); // go_version = None
        let cache = HashMap::new();
        std::fs::create_dir_all(root.join("projects/test-project")).unwrap();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &manifest);
        GoWork.activate(&ctx).unwrap();
    }

    #[test]
    fn current_uses_of_a_go_work_that_cannot_be_read_is_an_error() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("go.work");
        std::fs::write(&path, b"use ./a\n\xff\xfe\n").unwrap();
        assert!(read_current_uses_from_file(&path).is_err());
        std::fs::write(&path, "use (\n\t./a\n)\n").unwrap();
        assert_eq!(read_current_uses_from_file(&path).unwrap(), vec!["./a"]);
    }

    #[test]
    fn a_marked_single_use_folded_to_a_block_keeps_one_marker() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let project_dir = root.join("projects/test-project");
        std::fs::create_dir_all(root.join("projects/test-project")).unwrap();

        write_file(
            &project_dir,
            "go.work",
            "// managed by repoweave\nuse ./github/test/repoweave\n",
        );
        write_file(
            root,
            "github/test/repoweave/go.mod",
            "module example.com/repoweave\n\ngo 1.21\n",
        );
        write_file(
            root,
            "github/test/some-go-tool/go.mod",
            "module example.com/some-go-tool\n\ngo 1.21\n",
        );

        let manifest = make_manifest_local(vec![
            ("github/test/repoweave", Role::Owned),
            ("github/test/some-go-tool", Role::Owned),
        ]);
        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::default();
        let cache = HashMap::new();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &manifest);

        GoWork.activate(&ctx).unwrap();

        let text = std::fs::read_to_string(project_dir.join("go.work")).unwrap();
        assert_eq!(
            text.matches("// managed by repoweave").count(),
            1,
            "the marker must appear exactly once: {text}"
        );
        let marker_line = text
            .lines()
            .position(|l| l.trim() == "// managed by repoweave")
            .expect("marker must be present");
        let use_line = text
            .lines()
            .position(|l| l.trim().starts_with("use"))
            .expect("use block must be present");
        assert_eq!(
            marker_line + 1,
            use_line,
            "the marker must sit immediately above the use block, not inside it: {text}"
        );
    }

    fn seed_member_without_go_directive(root: &Path) {
        write_file(
            root,
            "github/test/repoweave/go.mod",
            "module example.com/repoweave\n",
        );
    }

    #[test]
    fn greenfield_without_go_version_writes_no_go_line() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        seed_member_without_go_directive(root);

        activate_in(root);

        let text = std::fs::read_to_string(root.join("projects/test-project/go.work")).unwrap();
        assert!(
            go_directive_in(&text).is_none(),
            "rwv must not invent a go-line it has no value for: {text}"
        );
        assert!(
            text.contains("./github/test/repoweave"),
            "use entry must be present: {text}"
        );
    }

    // -----------------------------------------------------------------------
    // Greenfield: no existing go.work, max_go_version detects 1.22 from
    //   member go.mod. The go-line should be written at greenfield.
    // -----------------------------------------------------------------------

    #[test]
    fn greenfield_go_line_written_from_max_go_version() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let project_dir = root.join("projects/test-project");
        std::fs::create_dir_all(root.join("projects/test-project")).unwrap();

        // No existing go.work. Member go.mod reports go 1.22.
        write_file(
            root,
            "github/test/repoweave/go.mod",
            "module example.com/repoweave\n\ngo 1.22\n",
        );

        let manifest = make_manifest_local(vec![("github/test/repoweave", Role::Owned)]);
        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::default(); // go_version = None
        let cache = HashMap::new();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &manifest);

        let integration = GoWork;
        integration.activate(&ctx).unwrap();

        let text = std::fs::read_to_string(project_dir.join("go.work")).unwrap();

        // go 1.22 written from max_go_version (DefaultOnly on a missing key).
        assert!(
            text.contains("go 1.22"),
            "go 1.22 must be written at greenfield from max_go_version: {text}"
        );
    }

    // -----------------------------------------------------------------------
    // Existing file with marker but no go-line: DefaultOnly should write the
    //   default version into the missing slot.
    // -----------------------------------------------------------------------

    #[test]
    fn existing_without_go_line_defaultonly_writes_default() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let project_dir = root.join("projects/test-project");
        std::fs::create_dir_all(root.join("projects/test-project")).unwrap();

        // go.work with marker + use block but NO go-line.
        let seed = concat!(
            "// managed by repoweave\n",
            "use (\n",
            "\t./github/test/repoweave\n",
            ")\n"
        );
        write_file(&project_dir, "go.work", seed);

        // Member go.mod reports go 1.23.
        write_file(
            root,
            "github/test/repoweave/go.mod",
            "module example.com/repoweave\n\ngo 1.23\n",
        );

        let manifest = make_manifest_local(vec![("github/test/repoweave", Role::Owned)]);
        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::default(); // go_version = None
        let cache = HashMap::new();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &manifest);

        let integration = GoWork;
        integration.activate(&ctx).unwrap();

        let text = std::fs::read_to_string(project_dir.join("go.work")).unwrap();

        // go 1.23 must be written — DefaultOnly fills an absent key.
        assert!(
            text.contains("go 1.23"),
            "go 1.23 must be written into missing go-line slot (DefaultOnly): {text}"
        );
    }

    // -----------------------------------------------------------------------
    // Guard: go-line drift (DefaultOnly) is CLEAN, mirroring cargo's
    //   resolver_default_only_drift_is_clean. The on-disk go-line is far
    //   below what the member go.mod requires; verify() must not report
    //   that as drift.
    // -----------------------------------------------------------------------

    #[test]
    fn go_directive_default_only_drift_is_clean() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let project_dir = root.join("projects/test-project");
        std::fs::create_dir_all(root.join("projects/test-project")).unwrap();

        let seed = concat!(
            "go 1.21\n\n",
            "// managed by repoweave\n",
            "use (\n",
            "\t./github/test/repoweave\n",
            ")\n"
        );
        write_file(&project_dir, "go.work", seed);

        write_file(
            root,
            "github/test/repoweave/go.mod",
            "module example.com/repoweave\n\ngo 1.26\n",
        );

        let manifest = make_manifest_local(vec![("github/test/repoweave", Role::Owned)]);
        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::default();
        let cache = HashMap::new();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &manifest);

        let issues = GoWork.verify(&ctx).unwrap();
        assert!(
            issues.is_empty(),
            "go-line drift (DefaultOnly) must be CLEAN — got: {issues:?}"
        );
    }

    // -----------------------------------------------------------------------
    // Guard: managed_files() returns go.work; generated_files() returns
    // go.work.sum.
    // -----------------------------------------------------------------------

    #[test]
    fn managed_files_split() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();

        touch(root, "github/test/repoweave/go.mod");

        let manifest = make_manifest_local(vec![("github/test/repoweave", Role::Owned)]);
        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::default();
        let cache = HashMap::new();
        std::fs::create_dir_all(root.join("projects/test-project")).unwrap();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &manifest);

        let integration = GoWork;
        let gen = integration.generated_files(&ctx);
        let man = integration.managed_files(&ctx);

        assert!(
            !gen.iter().any(|f| f.name() == "go.work"),
            "go.work must not be in generated_files"
        );
        assert!(
            gen.contains(&SurfacedFile::written_through_link("go.work.sum")),
            "go.work.sum must be in generated_files, as a path a tool writes at \
             the weave root rather than one rwv authors: {gen:?}"
        );
        assert!(
            man.contains(&SurfacedFile::written_at_source("go.work")),
            "go.work must be in managed_files, and rwv authors it into the \
             project dir: {man:?}"
        );
    }

    // -----------------------------------------------------------------------
    // member-incompatibility: the go-line is below what the members require.
    //   Distinct from drift — the DefaultOnly contract keeps divergence
    //   CLEAN, and this coexists with that.
    // -----------------------------------------------------------------------

    /// Build a workspace whose go.work carries `go_work_version` (or no
    /// go-line at all when `None`) and whose single member's go.mod declares
    /// `member_version`.
    fn seed_go_workspace(root: &Path, go_work_version: Option<&str>, member_version: &str) {
        let seed = match go_work_version {
            Some(v) => {
                format!("go {v}\n\n// managed by repoweave\nuse (\n\t./github/test/repoweave\n)\n")
            }
            None => "// managed by repoweave\nuse (\n\t./github/test/repoweave\n)\n".to_string(),
        };
        write_file(root, "projects/test-project/go.work", &seed);
        write_file(
            root,
            "github/test/repoweave/go.mod",
            &format!("module example.com/repoweave\n\ngo {member_version}\n"),
        );
    }

    fn member_incompatibility_for(
        root: &Path,
        manifest: &Manifest,
        project: &ProjectName,
        config: &IntegrationConfig,
        cache: &HashMap<String, Vec<String>>,
    ) -> Option<MemberIncompatibility> {
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, project, cache, None);
        let ctx = base.build_context(config, manifest);
        GoWork.member_incompatibility(&ctx).unwrap()
    }

    /// Build a workspace whose go.work carries `go_work_version` and whose
    /// members — one go.mod per `(repo path, go version)` — declare the given
    /// requirements. The multi-member counterpart of [`seed_go_workspace`]:
    /// with a single member, `max`, `min` and first-found are the same value,
    /// so aggregation only becomes observable here.
    fn seed_multi_member_workspace(root: &Path, go_work_version: &str, members: &[(&str, &str)]) {
        let uses: String = members.iter().map(|(p, _)| format!("\t./{p}\n")).collect();
        write_file(
            root,
            "projects/test-project/go.work",
            &format!("go {go_work_version}\n\n// managed by repoweave\nuse (\n{uses})\n"),
        );
        for (path, version) in members {
            let name = path.split('/').next_back().unwrap();
            write_file(
                root,
                &format!("{path}/go.mod"),
                &format!("module example.com/{name}\n\ngo {version}\n"),
            );
        }
    }

    /// Run the predicate over a multi-member workspace and return the finding.
    fn probe_members(
        go_work_version: &str,
        members: &[(&str, &str)],
    ) -> Option<MemberIncompatibility> {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        seed_multi_member_workspace(root, go_work_version, members);

        let manifest =
            make_manifest_local(members.iter().map(|(p, _)| (*p, Role::Owned)).collect());
        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::default();
        let cache = HashMap::new();
        member_incompatibility_for(root, &manifest, &project, &config, &cache)
    }

    /// Run the predicate over a one-member workspace and return the finding.
    fn probe(go_work_version: Option<&str>, member_version: &str) -> Option<MemberIncompatibility> {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        seed_go_workspace(root, go_work_version, member_version);

        let manifest = make_manifest_local(vec![("github/test/repoweave", Role::Owned)]);
        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::default();
        let cache = HashMap::new();
        member_incompatibility_for(root, &manifest, &project, &config, &cache)
    }

    #[test]
    fn member_incompatibility_reports_pin_below_max_member() {
        let found = probe(Some("1.21"), "1.26").expect("go 1.21 under a member's 1.26 is a breach");
        assert_eq!(found.key(), "go");
        assert_eq!(found.on_disk(), "1.21", "the value go.work holds");
        assert_eq!(found.required(), "1.26", "the value the member requires");
        assert_eq!(found.required_by(), "github/test/repoweave/go.mod");
        let issue = found.into_issue();

        assert_eq!(issue.source, IssueSource::integration("go-work"));
        assert!(
            !issue.safe_to_fix,
            "member-incompatibility is never auto-repairable: {issue:?}"
        );
        assert!(
            issue.message.to_string().contains("member-incompatibility"),
            "message must carry the kind tag; got: {}",
            issue.message
        );
        assert!(
            issue.message.to_string().contains("1.21")
                && issue.message.to_string().contains("1.26"),
            "message must name both the on-disk value and the requirement; got: {}",
            issue.message
        );
        assert!(
            issue
                .message
                .to_string()
                .contains("github/test/repoweave/go.mod"),
            "message must name the member carrying the requirement; got: {}",
            issue.message
        );
    }

    #[test]
    fn member_incompatibility_message_names_both_remedies_and_never_fix() {
        let issue = probe(Some("1.21"), "1.26")
            .expect("fixture must produce a finding")
            .into_issue();

        // Both remedies, in both directions — the operator's choice, not rwv's.
        assert!(
            issue.message.to_string().contains("raise"),
            "message must offer raising the managed value; got: {}",
            issue.message
        );
        assert!(
            issue.message.to_string().contains("lower the requirement"),
            "message must offer lowering the member requirement; got: {}",
            issue.message
        );
        // `--fix` re-runs activate(), which refuses to overwrite an existing
        // DefaultOnly value by design. Advertising it would be a lie.
        assert!(
            !issue.message.to_string().contains("--fix"),
            "message must never advertise --fix; got: {}",
            issue.message
        );
    }

    #[test]
    fn member_incompatibility_silent_when_pin_meets_or_exceeds_members() {
        assert!(
            probe(Some("1.26"), "1.26").is_none(),
            "an on-disk value equal to the requirement is compatible"
        );
        assert!(
            probe(Some("1.27"), "1.26").is_none(),
            "an on-disk value above the requirement is compatible"
        );
        assert!(
            probe(Some("1.26.1"), "1.26").is_none(),
            "a patch-level bump above the requirement is compatible"
        );
    }

    #[test]
    fn member_incompatibility_silent_when_requirement_predates_enforcement() {
        // Measured with `go build` (go1.25 toolchain): a go.work pinned under
        // this exact pair exits 0 — go enforces the workspace/member
        // consistency check only from 1.21 requirements on.
        assert!(
            probe(Some("1.12"), "1.15").is_none(),
            "a member requiring less than go 1.21 is not something the \
             toolchain rejects, whatever the on-disk pin says"
        );
    }

    #[test]
    fn member_incompatibility_silent_when_go_line_absent() {
        // activate() seeds the go-line when it is absent, so there is no
        // operator choice yet to be incompatible with.
        assert!(
            probe(None, "1.26").is_none(),
            "an absent go-line is not a breach — activate() seeds it"
        );
    }

    #[test]
    fn member_incompatibility_compares_numerically_not_lexicographically() {
        // "1.9" sorts ABOVE "1.21" as a string and BELOW it as a version.
        // The string answer would silently miss a real broken build.
        assert!(
            probe(Some("1.9"), "1.21").is_some(),
            "go 1.9 under a member's go 1.21 is a breach"
        );
        assert!(
            probe(Some("1.26"), "1.26.1").is_some(),
            "go 1.26 under a member's go 1.26.1 is a breach"
        );
    }

    /// The requirement is the STRONGEST member's, not any member's. Three
    /// members straddle the pin, and the detection list is sorted by path, so
    /// the one that decides (`member-b`) is neither first nor last: min and
    /// first-found land on `member-a`'s 1.20, which the pin satisfies, and
    /// report nothing; last-found lands on `member-c`'s 1.22 and names the
    /// wrong member with the wrong version.
    #[test]
    fn member_incompatibility_takes_the_maximum_member_requirement() {
        let found = probe_members(
            "1.21",
            &[
                ("github/test/member-a", "1.20"),
                ("github/test/member-b", "1.26"),
                ("github/test/member-c", "1.22"),
            ],
        )
        .expect("go 1.21 is below member-b's 1.26 — the strongest requirement decides");
        let issue = found.into_issue();

        assert!(
            issue
                .message
                .to_string()
                .contains("github/test/member-b/go.mod"),
            "message must name the member carrying the strongest requirement; got: {}",
            issue.message
        );
        assert!(
            issue.message.to_string().contains("1.26"),
            "message must report the strongest requirement, not a weaker one; got: {}",
            issue.message
        );
        // Naming a member the pin already satisfies would send the operator to
        // a file that needs no change.
        assert!(
            !issue.message.to_string().contains("1.20")
                && !issue.message.to_string().contains("member-a"),
            "message must not name a member the pin already satisfies; got: {}",
            issue.message
        );
        assert!(
            !issue.message.to_string().contains("1.22")
                && !issue.message.to_string().contains("member-c"),
            "message must not name a member the pin already satisfies; got: {}",
            issue.message
        );
    }

    #[test]
    fn member_incompatibility_silent_when_every_member_is_below_the_pin() {
        assert!(
            probe_members(
                "1.26",
                &[
                    ("github/test/member-a", "1.20"),
                    ("github/test/member-b", "1.21"),
                    ("github/test/member-c", "1.22"),
                ],
            )
            .is_none(),
            "a pin above every member's requirement is compatible, however many members there are"
        );
    }

    /// DefaultOnly coexistence: on ONE fixture, `verify()` reports CLEAN (the
    /// DefaultOnly go-line is the operator's, permanently) while the
    /// member-incompatibility predicate reports the breach. The two facts are
    /// separate; neither reinterprets the other. `go_directive_default_only_
    /// drift_is_clean` pins the CLEAN half on its own.
    #[test]
    fn member_incompatibility_coexists_with_clean_verify() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        seed_go_workspace(root, Some("1.21"), "1.26");

        let manifest = make_manifest_local(vec![("github/test/repoweave", Role::Owned)]);
        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::default();
        let cache = HashMap::new();
        std::fs::create_dir_all(root.join("projects/test-project")).unwrap();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &manifest);

        let drift = GoWork.verify(&ctx).unwrap();
        assert!(
            drift.is_empty(),
            "DefaultOnly divergence stays CLEAN in verify() — got: {drift:?}"
        );

        let found = GoWork.member_incompatibility(&ctx).unwrap();
        assert!(
            found.is_some(),
            "the same fixture must still report the incompatibility"
        );
    }
}
