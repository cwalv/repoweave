//! What each ecosystem tool's mutating verbs do to the weave root's surfaced
//! files, run for real against weaves built through rwv verbs.
//!
//! One row is one (integration, tool verb, layout): build a weave, run the
//! verb at its root (or inside a member), check the surfacing invariants
//! leniently, run the repair `rwv doctor` itself advises, check them again
//! strictly. A tool whose write replaced a surfaced link by a real file, or
//! that left a link dangling, reddens the row. Every dependency is a path or
//! workspace dependency between the two members, and every cache lives in the
//! fixture, so no row reaches a registry.
//!
//! The rows run only where `RWV_TOOL_MATRIX=run`; with it set a missing tool
//! fails the row, because the stage runs on a prepared host and a skip there
//! would be an unmeasured integration. Each row writes one `MEASURED` line per
//! surfaced name to stderr: whether the tool's write left the link or a real
//! file.
#![cfg(unix)]

use std::path::{Path, PathBuf};

use crate::common;
use crate::common::surfacing_invariants::{self, Baseline, Class, Strictness};

const STAGE: &str = "scripts/ci-local.sh --stages=tool-matrix";
const PROJECT: &str = "demo";

#[derive(Clone, Copy, Debug)]
enum Eco {
    Cargo,
    Go,
    Uv,
    Npm,
    Pnpm,
}

#[derive(Clone, Copy, Debug)]
enum Layout {
    Primary,
    Workweave,
}

#[derive(Clone, Copy, Debug)]
enum Prep {
    None,
    BumpLibVersion,
    AppDependsOnLib,
}

#[derive(Clone, Copy, Debug)]
enum At {
    Root,
    Member(&'static str),
}

struct Row {
    name: &'static str,
    eco: Eco,
    layout: Layout,
    prep: Prep,
    at: At,
    argv: &'static [&'static str],
    expects: &'static [(&'static str, Class)],
}

impl Eco {
    fn tools(self) -> &'static [&'static str] {
        match self {
            Eco::Cargo => &["cargo"],
            Eco::Go => &["go"],
            Eco::Uv => &["uv"],
            Eco::Npm => &["npm", "node"],
            Eco::Pnpm => &["pnpm", "node"],
        }
    }

    fn manifest(self) -> &'static str {
        match self {
            Eco::Cargo => "Cargo.toml",
            Eco::Go => "go.mod",
            Eco::Uv => "pyproject.toml",
            Eco::Npm | Eco::Pnpm => "package.json",
        }
    }

    fn dependency_spec(self) -> &'static str {
        match self {
            Eco::Pnpm => "workspace:*",
            _ => "*",
        }
    }

    fn files(self, name: &str, depends_on_lib: bool) -> Vec<(&'static str, String)> {
        match self {
            Eco::Cargo => {
                let dep = if depends_on_lib {
                    "\n[dependencies]\nlib = { path = \"../lib\" }\n"
                } else {
                    ""
                };
                let (source, body) = if name == "lib" {
                    ("src/lib.rs", "pub fn hi() {}\n".to_string())
                } else {
                    ("src/main.rs", "fn main() {}\n".to_string())
                };
                vec![
                    (
                        "Cargo.toml",
                        format!(
                            "[package]\nname = \"{name}\"\nversion = \"1.0.0\"\nedition = \"2021\"\n{dep}"
                        ),
                    ),
                    (source, body),
                ]
            }
            Eco::Go => {
                let (requires, body) = if name == "app" {
                    (
                        "\nrequire example.com/lib v0.0.0\n\nreplace example.com/lib => ../lib\n",
                        "package main\n\nimport \"example.com/lib\"\n\nfunc main() { _ = lib.Hello() }\n",
                    )
                } else {
                    (
                        "\nrequire example.org/dep v1.0.0\n",
                        "package lib\n\nimport \"example.org/dep\"\n\nfunc Hello() int { return dep.N() }\n",
                    )
                };
                vec![
                    (
                        "go.mod",
                        format!("module example.com/{name}\n\ngo 1.22\n{requires}"),
                    ),
                    ("main.go", body.to_string()),
                ]
            }
            Eco::Uv => {
                let dep = if depends_on_lib {
                    "dependencies = [\"lib\"]\n"
                } else {
                    ""
                };
                vec![(
                    "pyproject.toml",
                    format!(
                        "[project]\nname = \"{name}\"\nversion = \"1.0.0\"\nrequires-python = \">=3.9\"\n\
                         {dep}\n[tool.uv]\npackage = false\n"
                    ),
                )]
            }
            Eco::Npm | Eco::Pnpm => {
                let deps = if depends_on_lib {
                    format!(
                        ",\"dependencies\":{{\"lib\":\"{}\"}}",
                        self.dependency_spec()
                    )
                } else {
                    String::new()
                };
                vec![(
                    "package.json",
                    format!("{{\"name\":\"{name}\",\"version\":\"1.0.0\"{deps}}}\n"),
                )]
            }
        }
    }
}

const DEP_MODULE: &str = "example.org/dep";
const DEP_VERSION: &str = "v1.0.0";

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A zip of stored entries, the form `go` reads a module's source from.
fn stored_zip(entries: &[(String, &str)]) -> Vec<u8> {
    let mut body = Vec::new();
    let mut directory = Vec::new();
    for (name, content) in entries {
        let offset = body.len() as u32;
        let crc = crc32(content.as_bytes());
        let size = content.len() as u32;
        let name_len = name.len() as u16;
        let shared = |out: &mut Vec<u8>| {
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&33u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&name_len.to_le_bytes());
        };
        body.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        body.extend_from_slice(&20u16.to_le_bytes());
        shared(&mut body);
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(name.as_bytes());
        body.extend_from_slice(content.as_bytes());

        directory.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        directory.extend_from_slice(&20u16.to_le_bytes());
        directory.extend_from_slice(&20u16.to_le_bytes());
        shared(&mut directory);
        directory.extend_from_slice(&[0u8; 12]);
        directory.extend_from_slice(&offset.to_le_bytes());
        directory.extend_from_slice(name.as_bytes());
    }
    let count = entries.len() as u16;
    let mut zip = body;
    let directory_offset = zip.len() as u32;
    zip.extend_from_slice(&directory);
    zip.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    zip.extend_from_slice(&[0u8; 4]);
    zip.extend_from_slice(&count.to_le_bytes());
    zip.extend_from_slice(&count.to_le_bytes());
    zip.extend_from_slice(&(directory.len() as u32).to_le_bytes());
    zip.extend_from_slice(&directory_offset.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip
}

/// A module proxy in `go`'s file layout serving one dependency, so a row's
/// external module never needs the network.
fn write_module_proxy(dir: &Path) -> PathBuf {
    let versions = dir.join(DEP_MODULE).join("@v");
    std::fs::create_dir_all(&versions).unwrap();
    let go_mod = format!("module {DEP_MODULE}\n\ngo 1.22\n");
    let prefix = format!("{DEP_MODULE}@{DEP_VERSION}");
    std::fs::write(versions.join("list"), format!("{DEP_VERSION}\n")).unwrap();
    std::fs::write(
        versions.join(format!("{DEP_VERSION}.info")),
        format!("{{\"Version\":\"{DEP_VERSION}\",\"Time\":\"2024-01-01T00:00:00Z\"}}\n"),
    )
    .unwrap();
    std::fs::write(versions.join(format!("{DEP_VERSION}.mod")), &go_mod).unwrap();
    std::fs::write(
        versions.join(format!("{DEP_VERSION}.zip")),
        stored_zip(&[
            (format!("{prefix}/go.mod"), go_mod.as_str()),
            (
                format!("{prefix}/dep.go"),
                "package dep\n\nfunc N() int { return 1 }\n",
            ),
        ]),
    )
    .unwrap();
    dir.to_path_buf()
}

struct Host {
    tmp: tempfile::TempDir,
    envs: Vec<(String, String)>,
}

impl Host {
    fn new() -> Host {
        let tmp = common::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        let dir = |name: &str| {
            let path = cache.join(name);
            std::fs::create_dir_all(&path).unwrap();
            path.to_string_lossy().into_owned()
        };
        let envs = [
            (
                "GOPROXY",
                format!(
                    "file://{}",
                    write_module_proxy(&cache.join("goproxy")).display()
                ),
            ),
            ("GOSUMDB", "off".to_string()),
            ("GONOSUMDB", "*".to_string()),
            ("GOTOOLCHAIN", "local".to_string()),
            ("GOMODCACHE", dir("gomod")),
            ("GOPATH", dir("gopath")),
            ("GOCACHE", dir("gobuild")),
            ("UV_OFFLINE", "1".to_string()),
            ("UV_CACHE_DIR", dir("uv")),
            ("UV_PYTHON_DOWNLOADS", "never".to_string()),
            ("npm_config_offline", "true".to_string()),
            ("npm_config_cache", dir("npm")),
            ("npm_config_update_notifier", "false".to_string()),
            ("npm_config_audit", "false".to_string()),
            ("npm_config_fund", "false".to_string()),
            ("PNPM_HOME", dir("pnpm-home")),
            ("npm_config_store_dir", dir("pnpm-store")),
            ("CARGO_HOME", dir("cargo-home")),
            ("CARGO_TARGET_DIR", dir("cargo-target")),
            ("CARGO_NET_OFFLINE", "true".to_string()),
            ("XDG_CACHE_HOME", dir("xdg-cache")),
            ("XDG_DATA_HOME", dir("xdg-data")),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        Host { tmp, envs }
    }

    fn ws(&self) -> PathBuf {
        self.tmp.path().join("ws")
    }

    fn rwv(&self, args: &[&str], cwd: &Path) -> std::process::Output {
        common::rwv()
            .args(args)
            .envs(self.envs.iter().map(|(k, v)| (k, v)))
            .env_remove("GOFLAGS")
            .current_dir(cwd)
            .output()
            .unwrap()
    }

    fn rwv_ok(&self, args: &[&str], cwd: &Path) {
        let out = self.rwv(args, cwd);
        assert!(
            out.status.success(),
            "rwv {args:?} failed:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn origin(&self, name: &str, files: &[(&str, String)]) -> String {
        let bare = self.tmp.path().join(format!("origin/acme/{name}.git"));
        std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
        common::git_in(
            bare.parent().unwrap(),
            &[
                "init",
                "--bare",
                "--initial-branch=main",
                bare.to_str().unwrap(),
            ],
        );
        let seed = self.tmp.path().join(format!("seed-{name}"));
        common::git_in(
            self.tmp.path(),
            &["clone", bare.to_str().unwrap(), seed.to_str().unwrap()],
        );
        common::git_in(&seed, &["config", "user.email", "test@test.com"]);
        common::git_in(&seed, &["config", "user.name", "Test"]);
        std::fs::write(seed.join("README"), "seed").unwrap();
        for (path, content) in files {
            let file = common::under(&seed, path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, content).unwrap();
        }
        common::git_in(&seed, &["add", "."]);
        common::git_in(&seed, &["commit", "-m", "initial"]);
        common::git_in(&seed, &["push", "origin", "main"]);
        common::file_url(&bare)
    }

    /// A primary weave holding `lib` and `app` through rwv verbs only.
    fn build_weave(&self, eco: Eco, app_depends_on_lib: bool) -> PathBuf {
        let ws = self.ws();
        std::fs::create_dir_all(ws.join("projects")).unwrap();
        self.rwv_ok(&["init", PROJECT, "--history", "linear"], &ws);
        if matches!(eco, Eco::Pnpm) {
            self.rwv_ok(
                &["integration", "set-enabled", "npm-workspaces", "false"],
                &ws,
            );
            self.rwv_ok(
                &["integration", "set-enabled", "pnpm-workspaces", "true"],
                &ws,
            );
        }
        let lib = self.origin("lib", &eco.files("lib", false));
        let app = self.origin("app", &eco.files("app", app_depends_on_lib));
        self.rwv_ok(&["member", "add", &lib], &ws);
        self.rwv_ok(&["member", "add", &app], &ws);
        ws
    }
}

fn member_dir(root: &Path, name: &str) -> PathBuf {
    root.join("local/acme").join(name)
}

fn stage_enabled(row: &str) -> bool {
    if std::env::var("RWV_TOOL_MATRIX").as_deref() == Ok("run") {
        return true;
    }
    println!("tool matrix row {row} skipped: it runs in `{STAGE}`");
    false
}

fn describe(root: &Path, name: &str) -> &'static str {
    match root.join(name).symlink_metadata() {
        Err(_) => "absent",
        Ok(meta) if meta.file_type().is_symlink() => {
            if root.join(name).exists() {
                "link"
            } else {
                "dangling-link"
            }
        }
        Ok(meta) if meta.is_file() => "real-file",
        Ok(_) => "directory",
    }
}

fn announce(row: &Row, root: &Path, baseline: &Baseline) {
    use std::io::Write;
    let measured: Vec<String> = baseline
        .names()
        .map(|name| format!("{name}={}", describe(root, name)))
        .collect();
    let line = format!(
        "MEASURED {} [{:?} {:?} {}]: {}\n",
        row.name,
        row.eco,
        row.layout,
        row.argv.join(" "),
        measured.join(" ")
    );
    let _ = std::io::stderr().write_all(line.as_bytes());
}

fn apply_prep(row: &Row, root: &Path) {
    let lib = member_dir(root, "lib");
    match row.prep {
        Prep::None => {}
        Prep::BumpLibVersion => {
            let manifest = lib.join(row.eco.manifest());
            let text = std::fs::read_to_string(&manifest).unwrap();
            assert!(text.contains("1.0.0"), "{}", manifest.display());
            std::fs::write(&manifest, text.replace("1.0.0", "1.1.0")).unwrap();
        }
        Prep::AppDependsOnLib => {
            let app = member_dir(root, "app").join(row.eco.manifest());
            let files = row.eco.files("app", true);
            let (_, content) = files
                .iter()
                .find(|(name, _)| *name == row.eco.manifest())
                .unwrap();
            std::fs::write(app, content).unwrap();
        }
    }
}

fn require_tools(eco: Eco) {
    for tool in eco.tools() {
        assert!(
            which::which(tool).is_ok(),
            "`{tool}` is not on PATH, and the tool matrix fails rather than skips without it; \
             this stage runs on a host prepared with every ecosystem tool"
        );
    }
}

/// What doctor rightly reports once a row has changed a member's tree: its
/// own hand edit (`Prep`), or the `go.sum` a go verb writes into a member.
/// For the lenient pass only, a tool's rewrite of a file rwv attested is
/// reported too. Neither is damage to the surfacing the row measures.
fn allowed_findings(row: &Row, strictness: Strictness) -> &'static [&'static str] {
    match (row.prep, row.eco, strictness) {
        (Prep::None, Eco::Go, _) => &["working-tree-drift"],
        (Prep::None, _, _) => &[],
        (_, _, Strictness::Lenient) => &["working-tree-drift", "managed-file-drift"],
        (_, _, Strictness::Strict) => &["working-tree-drift"],
    }
}

fn repair_advised(host: &Host, root: &Path, allowed: &[&str]) {
    let findings: Vec<String> = surfacing_invariants::doctor_findings(root)
        .expect("doctor output")
        .into_iter()
        .filter(|f| !allowed.iter().any(|a| f.contains(a)))
        .collect();
    if findings.is_empty() {
        host.rwv_ok(&["status"], root);
        return;
    }
    let text = findings.join("\n");
    let command = common::advised_command(&text, "rwv");
    let repaired = common::run_advised_with_env(&command, root, &host.envs);
    assert!(
        repaired.status.success(),
        "advised `{command}` failed:\n{}\n{}",
        String::from_utf8_lossy(&repaired.stdout),
        String::from_utf8_lossy(&repaired.stderr)
    );
}

fn run_row(row: Row) {
    if !stage_enabled(row.name) {
        return;
    }
    require_tools(row.eco);
    let host = Host::new();
    let primary = host.build_weave(row.eco, !matches!(row.prep, Prep::AppDependsOnLib));
    let root = match row.layout {
        Layout::Primary => primary.clone(),
        Layout::Workweave => {
            host.rwv_ok(&["workweave", "create", "w"], &primary);
            let root = host.tmp.path().join(".workweaves").join("demo--w");
            assert!(root.is_dir(), "{} was not created", root.display());
            root
        }
    };
    let baseline = Baseline::capture(&root, PROJECT);
    surfacing_invariants::check(&root, PROJECT, &baseline, Strictness::Lenient, &[])
        .assert_clean(&format!("{}: after building the weave", row.name));

    apply_prep(&row, &root);
    let cwd = match row.at {
        At::Root => root.clone(),
        At::Member(name) => member_dir(&root, name),
    };
    let (program, args) = row.argv.split_first().unwrap();
    let ran = crate::common::cleared_env::command(program)
        .args(args)
        .envs(host.envs.iter().map(|(k, v)| (k, v)))
        .env_remove("GOFLAGS")
        .current_dir(&cwd)
        .output()
        .unwrap();
    assert!(
        ran.status.success(),
        "{}: `{}` failed in {}:\n{}\n{}",
        row.name,
        row.argv.join(" "),
        cwd.display(),
        String::from_utf8_lossy(&ran.stdout),
        String::from_utf8_lossy(&ran.stderr)
    );
    announce(&row, &root, &baseline);

    let lenient = surfacing_invariants::check(
        &root,
        PROJECT,
        &baseline,
        Strictness::Lenient,
        allowed_findings(&row, Strictness::Lenient),
    );
    lenient.assert_clean(&format!("{}: after the tool", row.name));
    for (name, class) in row.expects {
        assert_eq!(
            lenient.classes.get(*name),
            Some(class),
            "{}: `{name}` after the tool",
            row.name
        );
    }
    let pending: Vec<_> = lenient
        .classes
        .iter()
        .filter(|(_, class)| **class == Class::PendingAdoption)
        .collect();
    if !pending.is_empty() {
        use std::io::Write;
        let _ =
            std::io::stderr().write_all(format!("PENDING {}: {pending:?}\n", row.name).as_bytes());
    }

    let strict_allowed = allowed_findings(&row, Strictness::Strict);
    repair_advised(&host, &root, strict_allowed);
    surfacing_invariants::check(
        &root,
        PROJECT,
        &baseline,
        Strictness::Strict,
        strict_allowed,
    )
    .assert_clean(&format!("{}: after the advised repair", row.name));
}

macro_rules! row {
    ($(#[$meta:meta])* $name:ident, $eco:expr, $layout:expr, $prep:expr, $at:expr, $argv:expr, $expects:expr) => {
        $(#[$meta])*
        #[test]
        fn $name() {
            run_row(Row {
                name: stringify!($name),
                eco: $eco,
                layout: $layout,
                prep: $prep,
                at: $at,
                argv: $argv,
                expects: $expects,
            });
        }
    };
}

row!(
    cargo_generate_lockfile_primary,
    Eco::Cargo,
    Layout::Primary,
    Prep::BumpLibVersion,
    At::Root,
    &["cargo", "generate-lockfile"],
    &[]
);
row!(
    cargo_generate_lockfile_workweave,
    Eco::Cargo,
    Layout::Workweave,
    Prep::BumpLibVersion,
    At::Root,
    &["cargo", "generate-lockfile"],
    &[]
);
row!(
    cargo_build_primary,
    Eco::Cargo,
    Layout::Primary,
    Prep::BumpLibVersion,
    At::Root,
    &["cargo", "build"],
    &[]
);
row!(
    cargo_build_workweave,
    Eco::Cargo,
    Layout::Workweave,
    Prep::BumpLibVersion,
    At::Root,
    &["cargo", "build"],
    &[]
);
row!(
    cargo_update_primary,
    Eco::Cargo,
    Layout::Primary,
    Prep::BumpLibVersion,
    At::Root,
    &["cargo", "update"],
    &[]
);
row!(
    cargo_update_workweave,
    Eco::Cargo,
    Layout::Workweave,
    Prep::BumpLibVersion,
    At::Root,
    &["cargo", "update"],
    &[]
);

row!(
    go_work_sync_primary,
    Eco::Go,
    Layout::Primary,
    Prep::None,
    At::Root,
    &["go", "work", "sync"],
    &[("go.work.sum", Class::NotYetGenerated)]
);
row!(
    go_build_primary,
    Eco::Go,
    Layout::Primary,
    Prep::None,
    At::Root,
    &["go", "build", "example.com/app/..."],
    &[("go.work.sum", Class::Generated)]
);
row!(
    go_mod_download_primary,
    Eco::Go,
    Layout::Primary,
    Prep::None,
    At::Root,
    &["go", "mod", "download"],
    &[("go.work.sum", Class::Generated)]
);
row!(
    go_mod_tidy_primary,
    Eco::Go,
    Layout::Primary,
    Prep::None,
    At::Member("app"),
    &["go", "mod", "tidy"],
    &[("go.work.sum", Class::NotYetGenerated)]
);
row!(
    go_work_sync_workweave,
    Eco::Go,
    Layout::Workweave,
    Prep::None,
    At::Root,
    &["go", "work", "sync"],
    &[("go.work.sum", Class::NotYetGenerated)]
);
row!(
    go_build_workweave,
    Eco::Go,
    Layout::Workweave,
    Prep::None,
    At::Root,
    &["go", "build", "example.com/app/..."],
    &[("go.work.sum", Class::Generated)]
);
row!(
    go_mod_download_workweave,
    Eco::Go,
    Layout::Workweave,
    Prep::None,
    At::Root,
    &["go", "mod", "download"],
    &[("go.work.sum", Class::Generated)]
);
row!(
    go_mod_tidy_workweave,
    Eco::Go,
    Layout::Workweave,
    Prep::None,
    At::Member("app"),
    &["go", "mod", "tidy"],
    &[("go.work.sum", Class::NotYetGenerated)]
);
row!(
    uv_lock_primary,
    Eco::Uv,
    Layout::Primary,
    Prep::BumpLibVersion,
    At::Root,
    &["uv", "lock"],
    &[]
);
row!(
    uv_lock_workweave,
    Eco::Uv,
    Layout::Workweave,
    Prep::BumpLibVersion,
    At::Root,
    &["uv", "lock"],
    &[]
);
row!(
    uv_sync_primary,
    Eco::Uv,
    Layout::Primary,
    Prep::BumpLibVersion,
    At::Root,
    &["uv", "sync"],
    &[]
);
row!(
    uv_sync_workweave,
    Eco::Uv,
    Layout::Workweave,
    Prep::BumpLibVersion,
    At::Root,
    &["uv", "sync"],
    &[]
);
row!(
    uv_lock_upgrade_primary,
    Eco::Uv,
    Layout::Primary,
    Prep::BumpLibVersion,
    At::Root,
    &["uv", "lock", "--upgrade"],
    &[]
);
row!(
    uv_lock_upgrade_workweave,
    Eco::Uv,
    Layout::Workweave,
    Prep::BumpLibVersion,
    At::Root,
    &["uv", "lock", "--upgrade"],
    &[]
);

row!(
    npm_install_primary,
    Eco::Npm,
    Layout::Primary,
    Prep::BumpLibVersion,
    At::Root,
    &["npm", "install"],
    &[]
);
row!(
    npm_install_workweave,
    Eco::Npm,
    Layout::Workweave,
    Prep::BumpLibVersion,
    At::Root,
    &["npm", "install"],
    &[]
);
row!(
    npm_install_after_dependency_change_primary,
    Eco::Npm,
    Layout::Primary,
    Prep::AppDependsOnLib,
    At::Root,
    &["npm", "install"],
    &[]
);
row!(
    npm_install_after_dependency_change_workweave,
    Eco::Npm,
    Layout::Workweave,
    Prep::AppDependsOnLib,
    At::Root,
    &["npm", "install"],
    &[]
);
row!(
    npm_install_workspace_package_primary,
    Eco::Npm,
    Layout::Primary,
    Prep::None,
    At::Root,
    &["npm", "install", "lib"],
    &[]
);
row!(
    npm_install_workspace_package_workweave,
    Eco::Npm,
    Layout::Workweave,
    Prep::None,
    At::Root,
    &["npm", "install", "lib"],
    &[]
);

row!(
    pnpm_install_primary,
    Eco::Pnpm,
    Layout::Primary,
    Prep::BumpLibVersion,
    At::Root,
    &["pnpm", "install"],
    &[]
);
row!(
    pnpm_install_workweave,
    Eco::Pnpm,
    Layout::Workweave,
    Prep::BumpLibVersion,
    At::Root,
    &["pnpm", "install"],
    &[]
);
row!(
    pnpm_install_after_dependency_change_primary,
    Eco::Pnpm,
    Layout::Primary,
    Prep::AppDependsOnLib,
    At::Root,
    &["pnpm", "install"],
    &[]
);
row!(
    pnpm_install_after_dependency_change_workweave,
    Eco::Pnpm,
    Layout::Workweave,
    Prep::AppDependsOnLib,
    At::Root,
    &["pnpm", "install"],
    &[]
);

/// A second `rwv materialize` with nothing changed runs pnpm without a
/// terminal and leaves what is in `node_modules` where it is.
fn pnpm_second_materialize_row(layout: Layout, name: &str) {
    if !stage_enabled(name) {
        return;
    }
    require_tools(Eco::Pnpm);
    let host = Host::new();
    let ws = host.build_weave(Eco::Pnpm, true);
    let root = match layout {
        Layout::Primary => ws.clone(),
        Layout::Workweave => {
            host.rwv_ok(&["workweave", "create", "w"], &ws);
            host.tmp.path().join(".workweaves").join("demo--w")
        }
    };
    host.rwv_ok(&["materialize"], &root);
    let modules = root.join("projects").join(PROJECT).join("node_modules");
    let marker = modules.join("kept-by-the-operator");
    std::fs::write(&marker, "").unwrap();

    let out = host.rwv(&["materialize"], &root);
    assert!(
        out.status.success(),
        "{name}: the second materialize failed:\n{}",
        text_of(&out)
    );
    assert!(
        marker.exists(),
        "{name}: the second materialize rebuilt node_modules:\n{}",
        text_of(&out)
    );
}

#[test]
fn pnpm_second_materialize_primary() {
    pnpm_second_materialize_row(Layout::Primary, "pnpm_second_materialize_primary");
}

#[test]
fn pnpm_second_materialize_workweave() {
    pnpm_second_materialize_row(Layout::Workweave, "pnpm_second_materialize_workweave");
}

#[derive(Clone, Copy, Debug)]
enum Second {
    Npm,
    Uv,
}

impl Second {
    fn tools(self) -> &'static [&'static str] {
        match self {
            Second::Npm => &["npm", "node"],
            Second::Uv => &["uv"],
        }
    }

    fn files(self) -> Vec<(&'static str, String)> {
        match self {
            Second::Npm => vec![(
                "package.json",
                format!(
                    "{{\"name\":\"hook\",\"version\":\"1.0.0\",\"scripts\":{{\"install\":\"{}\"}}}}\n",
                    probed_cargo("cd ../../.. && cargo update")
                ),
            )],
            Second::Uv => vec![
                (
                    "pyproject.toml",
                    "[project]\nname = \"hook\"\nversion = \"1.0.0\"\nrequires-python = \">=3.9\"\n\n\
                     [build-system]\nrequires = []\nbuild-backend = \"backend\"\nbackend-path = [\".\"]\n\n\
                     [tool.uv]\ncache-keys = [{ file = \"pyproject.toml\" }, { file = \"../app/Cargo.toml\" }]\n"
                        .to_string(),
                ),
                ("backend.py", UV_BACKEND.to_string()),
            ],
        }
    }
}

/// The lock's checksum before and after `command`, written under
/// `$HOOK_PROBE`, so a row can show the hook's own write changed the bytes.
fn probed_cargo(command: &str) -> String {
    format!(
        "cd ../../.. && cksum Cargo.lock > $HOOK_PROBE/before && {} && cksum Cargo.lock > $HOOK_PROBE/after",
        command.trim_start_matches("cd ../../.. && ")
    )
}

const UV_BACKEND: &str = r#"import base64, hashlib, os, subprocess, zipfile

NAME = "hook-1.0.0"


def _cksum(path):
    with open(path, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


def _cargo_at_root():
    root = os.path.abspath(os.path.join(os.getcwd(), "..", "..", ".."))
    probe = os.environ["HOOK_PROBE"]
    lock = os.path.join(root, "Cargo.lock")
    with open(os.path.join(probe, "before"), "w") as f:
        f.write(_cksum(lock))
    subprocess.run(["cargo", "build"], cwd=root, check=True)
    with open(os.path.join(probe, "after"), "w") as f:
        f.write(_cksum(lock))


def _metadata():
    return "Metadata-Version: 2.1\nName: hook\nVersion: 1.0.0\n"


def _wheel(directory, editable):
    name = NAME + "-py3-none-any.whl"
    entries = {
        NAME + ".dist-info/METADATA": _metadata(),
        NAME + ".dist-info/WHEEL": "Wheel-Version: 1.0\nGenerator: backend\nRoot-Is-Purelib: true\nTag: py3-none-any\n",
    }
    if editable:
        entries["hook.pth"] = os.getcwd() + "\n"
    records = []
    for path, text in entries.items():
        digest = base64.urlsafe_b64encode(hashlib.sha256(text.encode()).digest()).rstrip(b"=").decode()
        records.append("%s,sha256=%s,%d" % (path, digest, len(text.encode())))
    records.append(NAME + ".dist-info/RECORD,,")
    entries[NAME + ".dist-info/RECORD"] = "\n".join(records) + "\n"
    with zipfile.ZipFile(os.path.join(directory, name), "w") as z:
        for path, text in entries.items():
            z.writestr(path, text)
    return name


def _dist_info(directory):
    info = os.path.join(directory, NAME + ".dist-info")
    os.makedirs(info, exist_ok=True)
    with open(os.path.join(info, "METADATA"), "w") as f:
        f.write(_metadata())
    return NAME + ".dist-info"


def get_requires_for_build_wheel(config_settings=None):
    return []


def get_requires_for_build_editable(config_settings=None):
    return []


def prepare_metadata_for_build_wheel(metadata_directory, config_settings=None):
    return _dist_info(metadata_directory)


def prepare_metadata_for_build_editable(metadata_directory, config_settings=None):
    return _dist_info(metadata_directory)


def build_wheel(wheel_directory, config_settings=None, metadata_directory=None):
    _cargo_at_root()
    return _wheel(wheel_directory, False)


def build_editable(wheel_directory, config_settings=None, metadata_directory=None):
    _cargo_at_root()
    return _wheel(wheel_directory, True)
"#;

fn polyglot_row(second: Second, layout: Layout, cargo_installs: bool, name: &str) {
    if !stage_enabled(name) {
        return;
    }
    require_tools(Eco::Cargo);
    for tool in second.tools() {
        assert!(which::which(tool).is_ok(), "`{tool}` is not on PATH");
    }
    let mut host = Host::new();
    let probe = host.tmp.path().join("hook-probe");
    std::fs::create_dir_all(&probe).unwrap();
    host.envs.push((
        "HOOK_PROBE".to_string(),
        probe.to_string_lossy().into_owned(),
    ));

    let ws = host.ws();
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    host.rwv_ok(&["init", PROJECT, "--history", "linear"], &ws);
    let lib = host.origin("lib", &Eco::Cargo.files("lib", false));
    let hook = host.origin("hook", &second.files());
    let app = host.origin("app", &Eco::Cargo.files("app", true));
    host.rwv_ok(&["member", "add", &lib], &ws);
    host.rwv_ok(&["member", "add", &hook], &ws);
    let root = match layout {
        Layout::Primary => ws.clone(),
        Layout::Workweave => {
            host.rwv_ok(&["workweave", "create", "w"], &ws);
            let root = host.tmp.path().join(".workweaves").join("demo--w");
            assert!(root.is_dir(), "{} was not created", root.display());
            root
        }
    };
    let baseline = Baseline::capture(&root, PROJECT);
    surfacing_invariants::check(&root, PROJECT, &baseline, Strictness::Strict, &[])
        .assert_clean(&format!("{name}: after building the weave"));
    if !cargo_installs {
        host.rwv_ok(
            &["integration", "set", "cargo-workspace", "install", "false"],
            &root,
        );
    }
    let lock = root.join("Cargo.lock");
    let before_member_add = std::fs::read(&lock).unwrap();

    let mut hook_changed_lock = false;
    let mut measure = |verb: &str| {
        use std::io::Write;
        let probed = |file: &str| std::fs::read_to_string(probe.join(file)).unwrap_or_default();
        let (hook_before, hook_after) = (probed("before"), probed("after"));
        for file in ["before", "after"] {
            let _ = std::fs::remove_file(probe.join(file));
        }
        hook_changed_lock |= !hook_before.is_empty() && hook_before != hook_after;
        let line = format!(
            "MEASURED {name} [{second:?} {layout:?} {verb}]: hook saw lock {:?} -> {:?}, lock bytes differ from before the verb: {}, {}\n",
            hook_before.trim(),
            hook_after.trim(),
            before_member_add != std::fs::read(&lock).unwrap(),
            baseline
                .names()
                .map(|n| format!("{n}={}", describe(&root, n)))
                .collect::<Vec<_>>()
                .join(" ")
        );
        let _ = std::io::stderr().write_all(line.as_bytes());
    };

    host.rwv_ok(&["member", "add", &app], &root);
    measure("member add");
    if matches!(layout, Layout::Primary) {
        surfacing_invariants::check(&root, PROJECT, &baseline, Strictness::Strict, &[])
            .assert_clean(&format!("{name}: after `rwv member add`"));
    }

    host.rwv_ok(&["materialize"], &root);
    measure("materialize");
    surfacing_invariants::check(&root, PROJECT, &baseline, Strictness::Strict, &[])
        .assert_clean(&format!("{name}: after `rwv materialize`"));
    assert!(
        hook_changed_lock,
        "{name}: the second ecosystem's hook never changed Cargo.lock"
    );
}

macro_rules! polyglot {
    ($name:ident, $second:expr, $layout:expr, $cargo_installs:expr) => {
        #[test]
        fn $name() {
            polyglot_row($second, $layout, $cargo_installs, stringify!($name));
        }
    };
}

polyglot!(
    cargo_with_npm_hook_primary,
    Second::Npm,
    Layout::Primary,
    true
);
polyglot!(
    cargo_with_npm_hook_workweave,
    Second::Npm,
    Layout::Workweave,
    true
);
polyglot!(
    cargo_with_uv_hook_primary,
    Second::Uv,
    Layout::Primary,
    true
);
polyglot!(
    cargo_with_uv_hook_workweave,
    Second::Uv,
    Layout::Workweave,
    true
);
polyglot!(
    cargo_install_off_with_npm_hook_primary,
    Second::Npm,
    Layout::Primary,
    false
);
polyglot!(
    cargo_install_off_with_npm_hook_workweave,
    Second::Npm,
    Layout::Workweave,
    false
);
polyglot!(
    cargo_install_off_with_uv_hook_primary,
    Second::Uv,
    Layout::Primary,
    false
);
polyglot!(
    cargo_install_off_with_uv_hook_workweave,
    Second::Uv,
    Layout::Workweave,
    false
);

impl Eco {
    fn integration(self) -> &'static str {
        match self {
            Eco::Cargo => "cargo-workspace",
            Eco::Go => "go-work",
            Eco::Uv => "uv-workspace",
            Eco::Npm => "npm-workspaces",
            Eco::Pnpm => "pnpm-workspaces",
        }
    }

    fn lock(self) -> &'static str {
        match self {
            Eco::Cargo => "Cargo.lock",
            Eco::Go => "go.work.sum",
            Eco::Uv => "uv.lock",
            Eco::Npm => "package-lock.json",
            Eco::Pnpm => "pnpm-lock.yaml",
        }
    }
}

fn text_of(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// `locked = true` installs from a lock that matches, leaves the lock as it
/// is when a new member makes it stale (the membership verb still exits 0 and
/// names the setting; `rwv materialize` fails), and `locked false` lets the
/// tool take the new member into the lock.
fn locked_row(eco: Eco, layout: Layout, name: &str) {
    if !stage_enabled(name) {
        return;
    }
    require_tools(eco);
    let host = Host::new();
    let ws = host.build_weave(eco, true);
    let integration = eco.integration();
    host.rwv_ok(&["integration", "set", integration, "locked", "true"], &ws);
    let root = match layout {
        Layout::Primary => ws.clone(),
        Layout::Workweave => {
            host.rwv_ok(&["workweave", "create", "w"], &ws);
            host.tmp.path().join(".workweaves").join("demo--w")
        }
    };
    let lock = root.join("projects").join(PROJECT).join(eco.lock());
    let before = std::fs::read(&lock)
        .unwrap_or_else(|e| panic!("{name}: {} after building the weave: {e}", lock.display()));
    let unchanged = |verb: &str| {
        assert!(
            std::fs::read(&lock).unwrap() == before,
            "{name}: `{verb}` rewrote {} under locked = true",
            eco.lock()
        );
    };

    host.rwv_ok(&["materialize"], &root);
    unchanged("rwv materialize");

    let extra = host.origin("extra", &eco.files("extra", true));
    let out = host.rwv(&["member", "add", &extra], &root);
    let text = text_of(&out);
    assert!(out.status.success(), "{name}: member add failed:\n{text}");
    let stop = format!("rwv integration set {integration} locked false");
    if matches!(layout, Layout::Primary) {
        assert!(
            text.contains(&format!(
                "`locked = true` in `[integrations.{integration}]`"
            )) && text.contains(&stop),
            "{name}: the stale lock's warning names the setting:\n{text}"
        );
    }
    unchanged("rwv member add");

    let out = host.rwv(&["materialize"], &root);
    let text = text_of(&out);
    assert!(
        !out.status.success() && text.contains(&stop),
        "{name}: materialize fails on a stale locked install, naming the setting:\n{text}"
    );
    unchanged("rwv materialize");

    host.rwv_ok(
        &["integration", "set", integration, "locked", "false"],
        &root,
    );
    host.rwv_ok(&["materialize"], &root);
    let after = std::fs::read_to_string(&lock).unwrap();
    assert!(
        after.contains("extra"),
        "{name}: unlocking lets the tool take the new member into {}:\n{after}",
        eco.lock()
    );
    let baseline = Baseline::capture(&root, PROJECT);
    surfacing_invariants::check(&root, PROJECT, &baseline, Strictness::Strict, &[])
        .assert_clean(&format!("{name}: after `locked false`"));
}

/// A locked install with no lock to install from does not run, and the tool
/// writes no lock.
fn locked_without_a_lock_row(eco: Eco, name: &str) {
    if !stage_enabled(name) {
        return;
    }
    require_tools(eco);
    let host = Host::new();
    let ws = host.ws();
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    host.rwv_ok(&["init", PROJECT, "--history", "linear"], &ws);
    if matches!(eco, Eco::Pnpm) {
        host.rwv_ok(
            &["integration", "set-enabled", "npm-workspaces", "false"],
            &ws,
        );
        host.rwv_ok(
            &["integration", "set-enabled", "pnpm-workspaces", "true"],
            &ws,
        );
    }
    let integration = eco.integration();
    host.rwv_ok(&["integration", "set", integration, "locked", "true"], &ws);
    let lib = host.origin("lib", &eco.files("lib", false));
    let out = host.rwv(&["member", "add", &lib], &ws);
    let text = text_of(&out);
    assert!(
        out.status.success()
            && text.contains(&format!("{} records no resolve", eco.lock()))
            && text.contains(&format!("rwv integration set {integration} locked false")),
        "{name}: a locked install with no lock names the setting:\n{text}"
    );
    let lock = ws.join("projects").join(PROJECT).join(eco.lock());
    assert!(
        !lock.exists(),
        "{name}: a locked install wrote {}",
        lock.display()
    );
}

macro_rules! locked {
    ($name:ident, $eco:expr, $layout:expr) => {
        #[test]
        fn $name() {
            locked_row($eco, $layout, stringify!($name));
        }
    };
}

macro_rules! locked_without_a_lock {
    ($name:ident, $eco:expr) => {
        #[test]
        fn $name() {
            locked_without_a_lock_row($eco, stringify!($name));
        }
    };
}

locked!(cargo_locked_primary, Eco::Cargo, Layout::Primary);
locked!(cargo_locked_workweave, Eco::Cargo, Layout::Workweave);
locked!(uv_locked_primary, Eco::Uv, Layout::Primary);
locked!(uv_locked_workweave, Eco::Uv, Layout::Workweave);
locked!(npm_locked_primary, Eco::Npm, Layout::Primary);
locked!(npm_locked_workweave, Eco::Npm, Layout::Workweave);
locked!(pnpm_locked_primary, Eco::Pnpm, Layout::Primary);
locked!(pnpm_locked_workweave, Eco::Pnpm, Layout::Workweave);
locked_without_a_lock!(cargo_locked_without_a_lock, Eco::Cargo);
locked_without_a_lock!(uv_locked_without_a_lock, Eco::Uv);
locked_without_a_lock!(npm_locked_without_a_lock, Eco::Npm);
locked_without_a_lock!(pnpm_locked_without_a_lock, Eco::Pnpm);

/// A member whose checkout is gone is not installed over: `rwv materialize`
/// fails naming it, the lock stays as it was, and `rwv update` brings the
/// checkout back so that the next `rwv materialize` keeps the member in the lock.
fn listed_member_missing_row(eco: Eco, name: &str) {
    if !stage_enabled(name) {
        return;
    }
    require_tools(eco);
    let host = Host::new();
    let ws = host.build_weave(eco, true);
    let lock = ws.join("projects").join(PROJECT).join(eco.lock());
    let before = std::fs::read(&lock)
        .unwrap_or_else(|e| panic!("{name}: {} after building the weave: {e}", lock.display()));
    assert!(
        String::from_utf8_lossy(&before).contains("lib"),
        "{name}: the lock names lib before the checkout goes"
    );

    std::fs::remove_dir_all(member_dir(&ws, "lib")).unwrap();
    let out = host.rwv(&["materialize"], &ws);
    let text = text_of(&out);
    assert!(
        !out.status.success()
            && text.contains("local/acme/lib")
            && text.contains("its checkout is missing")
            && text.contains("rwv update"),
        "{name}: materialize refuses, naming the member and the way back:\n{text}"
    );
    assert!(
        std::fs::read(&lock).unwrap() == before,
        "{name}: the refused `rwv materialize` rewrote {}",
        eco.lock()
    );

    host.rwv_ok(&["update"], &ws);
    host.rwv_ok(&["materialize"], &ws);
    let after = std::fs::read_to_string(&lock).unwrap();
    assert!(
        after.contains("lib"),
        "{name}: the lock still names lib after `rwv update`:\n{after}"
    );
}

macro_rules! listed_member_missing {
    ($name:ident, $eco:expr) => {
        #[test]
        fn $name() {
            listed_member_missing_row($eco, stringify!($name));
        }
    };
}

listed_member_missing!(uv_listed_member_missing, Eco::Uv);
listed_member_missing!(npm_listed_member_missing, Eco::Npm);
listed_member_missing!(pnpm_listed_member_missing, Eco::Pnpm);

/// Returning at once builds nothing: the run is given a temp root that does
/// not exist, where any weave it began would fail to be made.
#[test]
fn without_the_stage_a_row_returns_at_once_naming_it() {
    let temp = common::tempdir().unwrap();
    let absent = temp.path().join("absent");
    let test = common::test_name(go_work_sync_primary);
    let out = crate::common::cleared_env::command(std::env::current_exe().unwrap())
        .args(test.selector())
        .arg("--nocapture")
        .env_remove("RWV_TOOL_MATRIX")
        .env("TMPDIR", &absent)
        .env("TMP", &absent)
        .env("TEMP", &absent)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert!(stdout.contains(STAGE), "{stdout}");
    assert!(stdout.contains("1 passed; 0 failed"), "{stdout}");
}
