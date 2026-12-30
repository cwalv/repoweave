use crate::integration::{
    DrivesTool, HookOutcome, Install, InstallRun, Integration, IntegrationContext, Issue,
    OwnedPath, SurfacedFile, Tool,
};
use crate::integrations::merge::{
    drift_issues, holds_owned_region, merge_activate, missing_issue, orphaned_region_issues,
    strip_deactivate, KeyPath, ManagedDoc, OwnedValue, Ownership, Pen, Remedy, YamlDoc,
};
use crate::member_files::MemberFiles;
use anyhow::Context;
use saphyr::{LoadableYamlNode, YamlOwned};
use std::path::Path;

pub struct PnpmWorkspaces;

/// Return the owned [`KeyPath`] for the `packages:` key.
///
/// `packages:` and `lockfileDir:` are the keys rwv manages in
/// pnpm-workspace.yaml, and it adds `virtualStoreDir:` where there is none. `catalog:`, `overrides:`, `peerDependencyRules:`,
/// `hoistPattern:`, and any user comments are strictly user content and are
/// never touched.
fn packages_key() -> KeyPath {
    vec!["packages".to_string()]
}

/// The owned `lockfileDir:` key: pnpm writes the lockfile, as a real file, in
/// the directory it names relative to the workspace root. A pnpm below
/// [`LOCKFILE_DIR_FLOOR`] ignores the key.
fn lockfile_dir_key() -> KeyPath {
    vec!["lockfileDir".to_string()]
}

/// The `virtualStoreDir:` key, written only where the file has none. pnpm
/// resolves its default store against the lockfile directory a second time
/// under a relative `lockfileDir:`, so it rebuilds `node_modules` at every
/// run; this value is the place pnpm would choose without `lockfileDir:`. A
/// value the operator set stays theirs; a value equal to this one is rwv's and
/// is stripped with the rest.
fn virtual_store_dir_key() -> KeyPath {
    vec!["virtualStoreDir".to_string()]
}

const VIRTUAL_STORE_DIR: &str = "node_modules/.pnpm";

/// Every key rwv always authors in pnpm-workspace.yaml.
fn owned_keys() -> Vec<KeyPath> {
    vec![packages_key(), lockfile_dir_key()]
}

/// Whether `path` holds an authored key without rwv's marker: the file is the
/// operator's, and activate writes nothing into it.
fn operator_holds_the_pen(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(doc) = YamlDoc::parse(&text) else {
        return false;
    };
    !doc.has_marker(&owned_keys()) && owned_keys().iter().any(|key| doc.key_present(key))
}

/// The keys to strip from the file at `path`: the authored ones, and
/// `virtualStoreDir:` where it still holds the value rwv wrote.
fn stripped_keys(path: &Path) -> Vec<KeyPath> {
    let mut keys = owned_keys();
    if read_pnpm_scalar(path, "virtualStoreDir").as_deref() == Some(VIRTUAL_STORE_DIR) {
        keys.push(virtual_store_dir_key());
    }
    keys
}

/// The project directory relative to the workspace root, spelled with `/`:
/// the value of `lockfileDir:`.
fn lockfile_dir(ctx: &IntegrationContext) -> String {
    crate::workspace::project_dir(Path::new(""), ctx.project())
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// The string scalar `key` of a `pnpm-workspace.yaml`, if it holds one.
fn read_pnpm_scalar(path: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let docs = YamlOwned::load_from_str(&text).ok()?;
    docs.first()?
        .as_mapping_get(key)?
        .as_str()
        .map(String::from)
}

/// Expand detected repos into pnpm workspace entries.
///
/// pnpm reads workspace member globs from `pnpm-workspace.yaml`'s `packages:`
/// key — it does **not** use `package.json`'s `workspaces` key at all.
///
/// A repo whose root `pnpm-workspace.yaml` declares its own `packages:` list
/// is a multi-package (monorepo) member. Listing the repo root in the
/// weave-root `pnpm-workspace.yaml` would orphan its sub-packages from pnpm's
/// install/link graph. Instead, emit `<repo-path>/<glob>` for each member glob.
///
/// Repos without a `pnpm-workspace.yaml`, or whose `pnpm-workspace.yaml` has
/// no `packages:` list, keep the single `<repo-path>` entry (existing
/// behavior).
fn expand_workspace_entries(files: MemberFiles<'_>, repo_paths: Vec<String>) -> Vec<String> {
    let mut entries = Vec::new();
    for repo in repo_paths {
        let own = files.text(&format!("{repo}/pnpm-workspace.yaml"));
        let globs = own.ok().and_then(|text| pnpm_packages_globs(&text));
        match globs {
            Some(globs) if !globs.is_empty() => {
                entries.extend(
                    globs
                        .iter()
                        .map(|g| format!("{}/{}", repo, g.strip_prefix("./").unwrap_or(g))),
                );
            }
            _ => entries.push(repo),
        }
    }
    entries
}

/// Read the `packages:` sequence from a `pnpm-workspace.yaml` file.
///
/// Returns `None` if the file is absent, unreadable, not valid YAML, or
/// has no `packages:` key. Non-string entries in the sequence are skipped.
fn read_pnpm_packages_globs(path: &Path) -> Option<Vec<String>> {
    pnpm_packages_globs(&std::fs::read_to_string(path).ok()?)
}

fn pnpm_packages_globs(text: &str) -> Option<Vec<String>> {
    let docs = YamlOwned::load_from_str(text).ok()?;
    let packages = docs.first()?.as_mapping_get("packages")?.as_sequence()?;
    Some(
        packages
            .iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect(),
    )
}

/// The first pnpm release that reads `lockfileDir:` from pnpm-workspace.yaml.
const LOCKFILE_DIR_FLOOR: (u64, u64) = (10, 6);

/// The `major.minor` that `pnpm --version` printed.
fn major_minor(version: &str) -> Option<(u64, u64)> {
    let mut parts = version.trim().split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

/// Refuse a pnpm that would ignore `lockfileDir:` and write the lockfile at
/// the weave root, outside every project.
fn require_lockfile_dir_support(program: &crate::tool_program::ToolProgram) -> anyhow::Result<()> {
    let out = program
        .command()
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .output()
        .with_context(|| format!("failed to run {program} --version"))?;
    let printed = String::from_utf8_lossy(&out.stdout);
    let (floor_major, floor_minor) = LOCKFILE_DIR_FLOOR;
    match major_minor(&printed) {
        Some(found) if found >= LOCKFILE_DIR_FLOOR => Ok(()),
        Some(_) => Err(crate::untokened!(
            IntegrationChannel,
            "pnpm {found} does not read lockfileDir from pnpm-workspace.yaml, so it would write \
             pnpm-lock.yaml at the weave root instead of the project directory; \
             pnpm-workspaces needs pnpm {floor_major}.{floor_minor} or later. Upgrade it with \
             `pnpm self-update`, or `corepack use pnpm@latest` where corepack manages it, then \
             run `rwv materialize`",
            found = printed.trim()
        )),
        None => Err(crate::untokened!(
            IntegrationChannel,
            "`{program} --version` printed {:?}, which is not a pnpm version",
            printed.trim()
        )),
    }
}

impl DrivesTool for PnpmWorkspaces {
    const TOOL: Tool = Tool::new("pnpm");
}

impl Integration for PnpmWorkspaces {
    fn name(&self) -> &str {
        "pnpm-workspaces"
    }

    fn tool(&self) -> Option<Tool> {
        Some(Self::TOOL)
    }

    fn settings_schema(&self) -> crate::integration::SettingsSchema {
        crate::integration::SettingsSchema::of::<crate::manifest::LockedInstallConfig>()
    }

    fn default_enabled(&self) -> bool {
        false
    }

    fn rivals(&self) -> &'static [&'static str] {
        &["npm-workspaces"]
    }

    fn detection_manifests(&self) -> &[&str] {
        &["package.json"]
    }

    fn activate(&self, ctx: &IntegrationContext) -> anyhow::Result<Vec<Issue>> {
        if let Err(issue) =
            ctx.settings_or_issue::<crate::manifest::LockedInstallConfig>(self.name())
        {
            return Ok(vec![issue]);
        }
        let paths = ctx.detect_repos_with_manifest("package.json");
        // The authored `packages:` list is a function of the manifest alone.
        // Returning early instead would make it a function of history too: the
        // last member's glob stays behind, in a marked key rwv still owns and
        // would no longer author.
        if paths.is_empty() {
            Self::strip_managed_region(ctx.output_dir())?;
            return Ok(Vec::new());
        }

        let path = ctx.output_dir().join("pnpm-workspace.yaml");

        // Expand multi-package member repos into prefixed globs before sorting.
        let paths = expand_workspace_entries(ctx.member_files(), paths);

        // Sorted list of member paths — deterministic output.
        let mut members: Vec<String> = paths.into_iter().map(|p| p.to_string()).collect();
        members.sort();

        let mut owned = vec![
            (
                packages_key(),
                Ownership::Author,
                OwnedValue::sorted_array(members),
            ),
            (
                lockfile_dir_key(),
                Ownership::Author,
                OwnedValue::String(lockfile_dir(ctx)),
            ),
        ];
        if !operator_holds_the_pen(&path) {
            owned.push((
                virtual_store_dir_key(),
                Ownership::DefaultOnly,
                OwnedValue::String(VIRTUAL_STORE_DIR.to_string()),
            ));
        }

        merge_activate::<YamlDoc>(&path, &owned)
            .with_context(|| format!("pnpm-workspaces: activate {}", path.display()))?;

        Ok(Vec::new())
    }

    fn deactivate(&self, root: &Path) -> anyhow::Result<()> {
        Self::strip_managed_region(root)
    }

    fn check(&self, ctx: &IntegrationContext) -> anyhow::Result<Vec<Issue>> {
        if let Err(issue) =
            ctx.settings_or_issue::<crate::manifest::LockedInstallConfig>(self.name())
        {
            return Ok(vec![issue]);
        }
        let paths = ctx.detect_repos_with_manifest("package.json");
        if paths.is_empty() {
            return Ok(vec![]);
        }

        let mut issues = Vec::new();
        issues.extend(super::tool_missing_issue(
            ctx,
            self,
            "; pnpm-lock.yaml, which it writes, does not exist until it runs",
        ));
        Ok(issues)
    }

    /// Content-correct check (Axis-2) for `pnpm-workspace.yaml`.
    ///
    /// States mirrored from cargo-workspace:
    ///
    /// - **MISSING** (`safe_to_fix=true`): file absent but repos detected.
    /// - **USER-HELD** (`safe_to_fix=false`): file present, has `packages:` key,
    ///   but NO `# managed by repoweave` marker.
    /// - **DRIFT** (`safe_to_fix=true`): marker present, `packages:` content
    ///   diverges from what the current config would generate.
    /// - **CLEAN**: marker present and content matches.
    fn verify(&self, ctx: &IntegrationContext) -> anyhow::Result<Vec<Issue>> {
        if let Err(issue) =
            ctx.settings_or_issue::<crate::manifest::LockedInstallConfig>(self.name())
        {
            return Ok(vec![issue]);
        }
        let repo_paths = ctx.detect_repos_with_manifest("package.json");
        if repo_paths.is_empty() {
            return Ok(orphaned_region_issues::<YamlDoc>(
                ctx.workspace_root(),
                self.name(),
                &ctx.output_dir().join("pnpm-workspace.yaml"),
                &owned_keys(),
                "rwv.toml declares no npm members, so packages: no longer \
                 belongs to rwv.",
            ));
        }

        let path = ctx.output_dir().join("pnpm-workspace.yaml");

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
        let doc = YamlDoc::parse(&text)
            .with_context(|| format!("parsing {} for verify", path.display()))?;

        // Compute expected vs on-disk; the shared helper normalizes both
        // (sort + dedup) so overlapping/repeated globs never cause a false
        // DRIFT, then dispatches USER-HELD → DRIFT → CLEAN.
        let expected: Vec<String> = expand_workspace_entries(ctx.member_files(), repo_paths);
        // Pre-lift pnpm collapsed absent → empty (`unwrap_or_default`) before
        // comparing; preserve that by passing `Some` of the (possibly empty) vec.
        let on_disk = read_pnpm_packages_globs(&path).unwrap_or_default();

        let user_held_remedy = format!(
            "An authoring verb writes neither `packages:` nor `lockfileDir:` into a file holding \
             either one unmarked. Add `# managed by repoweave` on its own line directly above \
             `packages:`, or delete both keys, then run `{}`",
            ctx.rwv_line("doctor --fix")
        );
        let remedy = |drift| Remedy {
            user_held: &user_held_remedy,
            drift,
        };
        let user_held =
            !doc.has_marker(&owned_keys()) && owned_keys().iter().any(|key| doc.key_present(key));
        let pen = |on_disk| match user_held {
            true => Pen::User,
            false => Pen::Rwv { on_disk },
        };
        let mut issues = drift_issues(
            ctx.workspace_root(),
            self.name(),
            &path,
            pen(Some(&on_disk)),
            &expected,
            remedy("on-disk packages: content differs from rwv.toml config."),
        );
        let lockfile_dir_on_disk: Vec<String> =
            read_pnpm_scalar(&path, "lockfileDir").into_iter().collect();
        let virtual_store_dir_on_disk: Vec<String> =
            match read_pnpm_scalar(&path, "virtualStoreDir") {
                Some(_) => vec![VIRTUAL_STORE_DIR.to_string()],
                None => Vec::new(),
            };
        let scalars = [
            (
                &lockfile_dir_on_disk,
                lockfile_dir(ctx),
                "on-disk lockfileDir: differs from the project directory, \
                 where pnpm must write the lockfile.",
            ),
            (
                &virtual_store_dir_on_disk,
                VIRTUAL_STORE_DIR.to_string(),
                "on-disk virtualStoreDir: is absent, so pnpm rebuilds \
                 node_modules at every run.",
            ),
        ];
        for (on_disk, expected, drift) in scalars {
            if !issues.is_empty() {
                break;
            }
            issues = drift_issues(
                ctx.workspace_root(),
                self.name(),
                &path,
                pen(Some(on_disk)),
                std::slice::from_ref(&expected),
                remedy(drift),
            );
        }
        Ok(issues)
    }

    fn tool_outputs(&self) -> &'static [&'static str] {
        &["node_modules"]
    }

    fn hook_has_work(&self, ctx: &IntegrationContext) -> anyhow::Result<bool> {
        Ok(!ctx.detect_repos_with_manifest("package.json").is_empty())
    }

    fn has_install_hook(&self) -> bool {
        true
    }

    fn install(&self, ctx: &IntegrationContext) -> anyhow::Result<Install> {
        if !self.hook_has_work(ctx)? {
            return Ok(Install::Nothing);
        }
        let listed = read_pnpm_packages_globs(&ctx.output_dir().join("pnpm-workspace.yaml"));
        super::require_listed_members_present(
            ctx,
            self.name(),
            &listed.unwrap_or_default(),
            "package.json",
        )?;
        let is_locked = super::installs_locked(ctx)?;
        let has_a_lock = ctx.output_dir().join("pnpm-lock.yaml").is_file();
        if is_locked && !has_a_lock {
            return Err(super::locked_without_a_lock(self.name(), "pnpm-lock.yaml"));
        }
        Ok(Install::Runs(InstallRun {
            args: match is_locked {
                true => &["install", "--frozen-lockfile"],
                false => &["install"],
            },
            lock: "pnpm-lock.yaml",
            seed: None,
            if_it_fails: is_locked.then(|| super::locked_fails(self.name(), "pnpm-lock.yaml")),
            notes_inputs: false,
            goes_on: has_a_lock,
        }))
    }

    fn require_tool_release(&self) -> anyhow::Result<()> {
        let program = crate::tool_program::ToolProgram::of(Self::TOOL);
        program.map_or(Ok(()), |program| require_lockfile_dir_support(&program))
    }

    fn activate_hook(&self, ctx: &IntegrationContext) -> anyhow::Result<HookOutcome> {
        match super::run_asked_for(self, ctx)? {
            Some(run) => super::install(self, ctx, &run),
            None => Ok(HookOutcome::Done),
        }
    }

    /// `pnpm-workspace.yaml`'s marked `packages:` block, and the
    /// `pnpm-lock.yaml` that workspace resolved. The lock rides on the
    /// workspace file's marker — see [`CargoWorkspace::owned_paths_on_disk`].
    ///
    /// [`CargoWorkspace::owned_paths_on_disk`]: crate::integrations::CargoWorkspace
    fn owned_paths_on_disk(&self, ctx: &IntegrationContext) -> Vec<OwnedPath> {
        if !holds_owned_region::<YamlDoc>(
            &ctx.output_dir().join("pnpm-workspace.yaml"),
            &[packages_key()],
        ) {
            return vec![];
        }
        let mut paths = vec![OwnedPath::MarkedRegion("pnpm-workspace.yaml".to_string())];
        if ctx.output_dir().join("pnpm-lock.yaml").is_file() {
            paths.push(OwnedPath::WholeFile("pnpm-lock.yaml".to_string()));
        }
        paths
    }

    fn generated_files(&self, ctx: &IntegrationContext) -> Vec<SurfacedFile> {
        if ctx.detect_repos_with_manifest("package.json").is_empty() {
            return vec![];
        }
        vec![SurfacedFile::written_at_source("pnpm-lock.yaml")]
    }

    /// The `node_modules` pnpm keeps beside the lockfile, under the project
    /// directory `lockfileDir:` names.
    fn per_weave_files(&self, ctx: &IntegrationContext) -> Vec<String> {
        if ctx.detect_repos_with_manifest("package.json").is_empty() {
            return Vec::new();
        }
        vec!["node_modules".to_owned()]
    }

    fn managed_files(&self, ctx: &IntegrationContext) -> Vec<SurfacedFile> {
        if ctx.detect_repos_with_manifest("package.json").is_empty() {
            return vec![];
        }
        // pnpm-workspace.yaml is a hybrid file: rwv owns the `packages:`
        // block; the user owns `catalog:`, `overrides:`, etc. It is
        // symlinked (via managed_files) but never gitignored, and
        // deactivate strips the owned region rather than deleting wholesale.
        vec![SurfacedFile::written_at_source("pnpm-workspace.yaml")]
    }
}

impl PnpmWorkspaces {
    /// Remove rwv's `packages:` list from the `pnpm-workspace.yaml` under
    /// `root`, leaving user-authored content untouched.
    ///
    /// Both callers reach this from the same premise — rwv has no `packages:`
    /// list to author — and they differ only in why: the project is going away,
    /// or its npm membership emptied. Marker-gated and idempotent, so it is safe
    /// over an absent file and over one the user holds the pen on.
    fn strip_managed_region(root: &Path) -> anyhow::Result<()> {
        let path = root.join("pnpm-workspace.yaml");
        strip_deactivate::<YamlDoc>(&path, &stripped_keys(&path))
            .with_context(|| format!("pnpm-workspaces: strip {}", path.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integration::IntegrationContextBase;
    use crate::integration::IssueKind;
    use crate::manifest::Manifest;
    use crate::manifest::{IntegrationConfig, ProjectName};
    use crate::workspace::WorkspaceSession;
    use std::collections::HashMap;

    /// The `packages:` list rwv authored while it had members must not outlive
    /// them: an emptied membership strips it, and reports it until something
    /// does.
    #[test]
    fn emptied_membership_strips_the_marked_packages_list() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let project_dir = root.join("projects/test-project");
        std::fs::create_dir_all(root.join("projects/test-project")).unwrap();
        let path = project_dir.join("pnpm-workspace.yaml");
        std::fs::write(
            &path,
            "# managed by repoweave\npackages:\n  - github/test/pkg\n",
        )
        .unwrap();

        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::default();
        let cache = HashMap::new();
        let no_members = Manifest::from_toml_str("[repositories]\n").unwrap();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &no_members);

        let issues = PnpmWorkspaces.verify(&ctx).unwrap();
        assert_eq!(issues.len(), 1, "expected one finding, got: {issues:?}");
        assert!(matches!(issues[0].kind, IssueKind::ManagedFileDrift(_)));
        assert!(issues[0].safe_to_fix, "the strip is the fix");

        PnpmWorkspaces.activate(&ctx).unwrap();
        assert!(
            !path.exists(),
            "nothing user-authored remained, so the file goes: {}",
            std::fs::read_to_string(&path).unwrap_or_default()
        );
    }

    #[test]
    fn the_lockfile_dir_is_authored_and_its_absence_is_drift() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let project_dir = root.join("projects/test-project");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::create_dir_all(root.join("github/test/pkg")).unwrap();
        std::fs::write(root.join("github/test/pkg/package.json"), "{}").unwrap();
        let path = project_dir.join("pnpm-workspace.yaml");
        std::fs::write(
            &path,
            "# managed by repoweave\npackages:\n  - github/test/pkg\n",
        )
        .unwrap();

        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::default();
        let cache = HashMap::new();
        let manifest = Manifest::from_toml_str(
            "[repositories.\"github/test/pkg\"]\ntype = \"git\"\n\
             url = \"https://example.com/pkg.git\"\nbranch = \"main\"\nrole = \"owned\"\n",
        )
        .unwrap();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &manifest);

        let issues = PnpmWorkspaces.verify(&ctx).unwrap();
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert!(matches!(issues[0].kind, IssueKind::ManagedFileDrift(_)));
        assert!(issues[0].safe_to_fix);

        PnpmWorkspaces.activate(&ctx).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("\nlockfileDir: projects/test-project\n")
                && text.contains("\nvirtualStoreDir: node_modules/.pnpm\n"),
            "{text}"
        );
        assert!(PnpmWorkspaces.verify(&ctx).unwrap().is_empty());
    }

    #[test]
    fn a_virtual_store_dir_the_operator_set_is_kept_and_one_rwv_wrote_is_stripped() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let project_dir = root.join("projects/test-project");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::create_dir_all(root.join("github/test/pkg")).unwrap();
        std::fs::write(root.join("github/test/pkg/package.json"), "{}").unwrap();
        let path = project_dir.join("pnpm-workspace.yaml");
        std::fs::write(
            &path,
            "# managed by repoweave\npackages:\n  - github/test/pkg\n\
             lockfileDir: projects/test-project\nvirtualStoreDir: D:/s\n",
        )
        .unwrap();

        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::default();
        let cache = HashMap::new();
        let manifest = Manifest::from_toml_str(
            "[repositories.\"github/test/pkg\"]\ntype = \"git\"\n\
             url = \"https://example.com/pkg.git\"\nbranch = \"main\"\nrole = \"owned\"\n",
        )
        .unwrap();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &manifest);

        assert!(PnpmWorkspaces.verify(&ctx).unwrap().is_empty());
        PnpmWorkspaces.activate(&ctx).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\nvirtualStoreDir: D:/s\n"), "{text}");

        PnpmWorkspaces.deactivate(&project_dir).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "virtualStoreDir: D:/s\n"
        );

        std::fs::remove_file(&path).unwrap();
        PnpmWorkspaces.activate(&ctx).unwrap();
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("\nvirtualStoreDir: node_modules/.pnpm\n"));
        PnpmWorkspaces.deactivate(&project_dir).unwrap();
        assert!(!path.exists());
    }

    /// One marker covers the file, so an unmarked `lockfileDir:` alone is the
    /// operator's pen on the file: activate authors nothing into it, and the
    /// finding says so rather than offering a regeneration that defers.
    #[test]
    fn an_unmarked_lockfile_dir_alone_holds_the_pen() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let project_dir = root.join("projects/test-project");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::create_dir_all(root.join("github/test/pkg")).unwrap();
        std::fs::write(root.join("github/test/pkg/package.json"), "{}").unwrap();
        let path = project_dir.join("pnpm-workspace.yaml");
        let hand_written = "lockfileDir: elsewhere\n";
        std::fs::write(&path, hand_written).unwrap();

        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::default();
        let cache = HashMap::new();
        let manifest = Manifest::from_toml_str(
            "[repositories.\"github/test/pkg\"]\ntype = \"git\"\n\
             url = \"https://example.com/pkg.git\"\nbranch = \"main\"\nrole = \"owned\"\n",
        )
        .unwrap();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &manifest);

        let issues = PnpmWorkspaces.verify(&ctx).unwrap();
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert_eq!(issues[0].kind, IssueKind::ManagedFileUserHeld);
        assert!(
            issues[0]
                .message
                .to_string()
                .contains("neither `packages:` nor `lockfileDir:`"),
            "{}",
            issues[0].message
        );
        PnpmWorkspaces.activate(&ctx).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), hand_written);
    }

    #[test]
    fn a_pnpm_version_reads_as_its_major_and_minor() {
        assert_eq!(major_minor("12.23.0\n"), Some((12, 23)));
        assert_eq!(major_minor("10.6.0"), Some((10, 6)));
        assert_eq!(major_minor("11.0.0-rc.1"), Some((11, 0)));
        assert_eq!(major_minor("not a version"), None);
        assert!(major_minor("10.5.9").unwrap() < LOCKFILE_DIR_FLOOR);
        assert!(major_minor("10.6.0").unwrap() >= LOCKFILE_DIR_FLOOR);
    }

    #[test]
    fn emptied_membership_leaves_an_unmarked_list_alone() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let project_dir = root.join("projects/test-project");
        std::fs::create_dir_all(root.join("projects/test-project")).unwrap();
        let path = project_dir.join("pnpm-workspace.yaml");
        let hand_written = "packages:\n  - github/test/pkg\n";
        std::fs::write(&path, hand_written).unwrap();

        let project = ProjectName::new("test-project").unwrap();
        let config = IntegrationConfig::default();
        let cache = HashMap::new();
        let no_members = Manifest::from_toml_str("[repositories]\n").unwrap();
        let session = WorkspaceSession::new(root);
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let ctx = base.build_context(&config, &no_members);

        assert!(
            PnpmWorkspaces.verify(&ctx).unwrap().is_empty(),
            "with no members there is nothing to cut over to, so nothing to say"
        );
        PnpmWorkspaces.activate(&ctx).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            hand_written,
            "rwv must not strip a list it never marked"
        );
    }

    #[test]
    fn read_pnpm_packages_globs_absent_file_is_none() {
        let tmp = crate::tempdir().unwrap();
        assert_eq!(
            read_pnpm_packages_globs(&tmp.path().join("pnpm-workspace.yaml")),
            None
        );
    }

    #[test]
    fn read_pnpm_packages_globs_unreadable_path_is_none() {
        let tmp = crate::tempdir().unwrap();
        // A directory is not readable as file text — read_to_string fails.
        assert_eq!(read_pnpm_packages_globs(tmp.path()), None);
    }

    #[test]
    fn read_pnpm_packages_globs_invalid_yaml_is_none() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("pnpm-workspace.yaml");
        // Unterminated flow sequence.
        std::fs::write(&path, "packages: [foo, bar\n").unwrap();
        assert_eq!(read_pnpm_packages_globs(&path), None);
    }

    #[test]
    fn read_pnpm_packages_globs_no_packages_key_is_none() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("pnpm-workspace.yaml");
        std::fs::write(&path, "catalog:\n  react: ^18\n").unwrap();
        assert_eq!(read_pnpm_packages_globs(&path), None);
    }

    #[test]
    fn read_pnpm_packages_globs_block_style() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("pnpm-workspace.yaml");
        std::fs::write(&path, "packages:\n  - packages/*\n  - apps/web\n").unwrap();
        assert_eq!(
            read_pnpm_packages_globs(&path),
            Some(vec!["packages/*".to_string(), "apps/web".to_string()])
        );
    }

    #[test]
    fn read_pnpm_packages_globs_flow_style() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("pnpm-workspace.yaml");
        std::fs::write(&path, "packages: [\"packages/*\", \"apps/web\"]\n").unwrap();
        assert_eq!(
            read_pnpm_packages_globs(&path),
            Some(vec!["packages/*".to_string(), "apps/web".to_string()])
        );
    }

    #[test]
    fn read_pnpm_packages_globs_skips_non_string_entries() {
        let tmp = crate::tempdir().unwrap();
        let path = tmp.path().join("pnpm-workspace.yaml");
        std::fs::write(&path, "packages:\n  - packages/*\n  - 42\n  - true\n").unwrap();
        assert_eq!(
            read_pnpm_packages_globs(&path),
            Some(vec!["packages/*".to_string()])
        );
    }
}
