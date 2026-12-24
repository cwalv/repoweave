//! What cargo-workspace makes of the files in a project's directory, over the
//! states it meets. `tests/fixtures/cargo/authored.json` holds each case's
//! answer, file by file, as the integration wrote it when each of its passes
//! still read and wrote the disk itself.

use crate::common;
use repoweave::file_plan::Draft;
use repoweave::integration::{Integration, IntegrationContext, IntegrationContextBase};
use repoweave::integrations::CargoWorkspace;
use repoweave::manifest::{IntegrationConfig, Manifest, ProjectName};
use repoweave::symlink::{create, LinkTarget};
use repoweave::workspace::WorkspaceSession;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

const LIB: &str = "github/acme/lib";
const APP: &str = "github/acme/app";
const PROJECT: &str = "projects/web";

struct Case {
    name: &'static str,
    repos: &'static [(&'static str, &'static str)],
    settings: &'static str,
    files: Vec<(&'static str, String)>,
}

fn package(name: &str, rest: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.2.0\"\nedition = \"2021\"\n{rest}")
}

const TWO: &[(&str, &str)] = &[(LIB, "owned"), (APP, "owned")];

const MADE: &str = "[workspace]\n# managed by rwv\nmembers = [\"github/acme/app\", \
                    \"github/acme/lib\"]\nresolver = \"2\"\n";

fn case(name: &'static str, settings: &'static str, files: &[(&'static str, &str)]) -> Case {
    let mut all = vec![
        ("github/acme/lib/Cargo.toml", package("lib", "")),
        (
            "github/acme/app/Cargo.toml",
            package(
                "app",
                "\n[dependencies]\nlib = { path = \"../lib\" }\n\n[dev-dependencies]\nalias = \
                 { package = \"tool\", version = \"0.2\" }\nforked = { git = \
                 \"https://example.com/forked.git\" }\nold = \"9\"\n",
            ),
        ),
        ("github/acme/refs/Cargo.toml", package("tool", "")),
        ("github/acme/forked/Cargo.toml", package("forked", "")),
        ("github/acme/old/Cargo.toml", package("old", "")),
    ];
    for (path, text) in files {
        all.retain(|(held, _)| held != path);
        all.push((path, text.to_string()));
    }
    Case {
        name,
        repos: TWO,
        settings,
        files: all,
    }
}

const WITH_SOURCES: &[(&str, &str)] = &[
    (LIB, "owned"),
    (APP, "owned"),
    ("github/acme/refs", "reference"),
    ("github/acme/forked", "reference"),
    ("github/acme/old", "reference"),
];

fn from(repos: &'static [(&'static str, &'static str)], case: Case) -> Case {
    Case { repos, ..case }
}

fn cases() -> Vec<Case> {
    let root = "projects/web/Cargo.toml";
    let config = "projects/web/.cargo/config.toml";
    let stale_config =
        "[patch.crates-io]\n# managed by rwv\ngone = { path = \"github/acme/gone\" }\n";
    let wrapped = "[build]\n# managed by rwv\nrustc-wrapper = \"git\"\n";
    let edited = "# mine, at the top\n[workspace]\n# managed by rwv\nmembers = [\"github/acme/lib\", \
                  \"by/hand\"] # mine too\n# and here\nresolver = \"1\"\n\n[workspace.dependencies]\n\
                  serde = \"1\"\n\n# speed\n[profile.dev]\nopt-level = 1\n\n[patch.crates-io]\nlib = \
                  { path = \"elsewhere\" }\n# managed by rwv\ngone = { path = \"github/acme/gone\" }\n";
    vec![
        case("nothing there yet", "", &[]),
        case("a second run", "", &[(root, MADE)]),
        case("a second run in CRLF", "", &[(root, &MADE.replace('\n', "\r\n"))]),
        case(
            "an edit in CRLF",
            "",
            &[(root, &edited.replace('\n', "\r\n"))],
        ),
        case("edits inside and outside the region", "", &[(root, edited)]),
        case(
            "edits and derived patches",
            "patch = \"derived\"",
            &[(root, edited)],
        ),
        case(
            "the workspace is the operator's",
            "patch = \"committed-paths\"",
            &[(root, "[workspace]\nmembers = [\"by/hand\"]\n")],
        ),
        case(
            "another table, no workspace",
            "",
            &[(root, "[profile.release]\nlto = true\n")],
        ),
        case(
            "a member not on disk, in the settings",
            "members.\"github/acme/absent\" = { include = [\"daemon\", \"client\", \"fuzz\"], \
             exclude = [\"fuzz\"] }",
            &[],
        )
        .also(&[
            (LIB, "owned"),
            (APP, "owned"),
            ("github/acme/absent", "owned"),
            ("github/acme/gone", "owned"),
        ]),
        case("the manifest does not read", "", &[(root, "[workspace\n")]),
        case(
            "a member's manifest does not read",
            "patch = \"derived\"",
            &[("github/acme/app/Cargo.toml", "[package\n"), (root, edited)],
        ),
        case("the settings do not read", "patch = 7", &[(root, edited)]),
        case(
            "patch is no table",
            "patch = \"committed-paths\"",
            &[(root, "patch = 1\n")],
        ),
        case("committed paths", "patch = \"committed-paths\"", &[]),
        from(WITH_SOURCES, case("derived", "patch = \"derived\"", &[])),
        from(
            WITH_SOURCES,
            case(
                "derived, in cargo's config",
                "patch = \"derived\"\npatch-surface = \"cargo-config\"",
                &[],
            ),
        ),
        from(
            WITH_SOURCES,
            case(
                "the patches move into cargo's config",
                "patch = \"derived\"\npatch-surface = \"cargo-config\"",
                &[(root, edited), (config, "[net]\noffline = true\n")],
            ),
        ),
        case(
            "the patches move out of cargo's config",
            "patch = \"committed-paths\"",
            &[(root, MADE), (config, stale_config)],
        ),
        case(
            "patches off, an operator's file beside cargo's config",
            "",
            &[
                (root, edited),
                (config, stale_config),
                ("projects/web/.cargo/audit.toml", ""),
            ],
        ),
        case("a wrapper this host has", "rustc-wrapper = \"git\"", &[]),
        case(
            "a wrapper and patches in one file",
            "rustc-wrapper = \"git\"\npatch = \"committed-paths\"\npatch-surface = \"cargo-config\"",
            &[(config, stale_config)],
        ),
        case(
            "a wrapper this host lacks",
            "rustc-wrapper = \"no-such-wrapper\"",
            &[(config, wrapped)],
        ),
        case(
            "a wrapper beside keys of the operator's",
            "rustc-wrapper = \"git\"",
            &[(config, &format!("{wrapped}jobs = 2\n"))],
        ),
        case(
            "cargo's config does not read",
            "rustc-wrapper = \"git\"",
            &[(config, "[build\n")],
        ),
        case("an empty config", "", &[(config, "")]),
        case(
            "the package table comes",
            "workspace-package = true",
            &[(root, MADE)],
        ),
        case(
            "the package table goes",
            "",
            &[(
                root,
                "[workspace]\n# managed by rwv\nmembers = []\nresolver = \"2\"\n\n# managed by \
                 rwv\n[workspace.package]\nlicense = \"MIT\"\n",
            )],
        ),
        case(
            "opted out",
            "exclude = [\"github/acme/app\", \"github/acme/never\"]",
            &[(
                root,
                "[workspace]\n# managed by rwv\n# excluded: github/acme/lib (opted out)\nmembers = \
                 [\"github/acme/app\"]\nresolver = \"2\"\n",
            )],
        ),
        case(
            "a member with a workspace of its own",
            "",
            &[(
                "github/acme/lib/Cargo.toml",
                "[workspace]\nmembers = [\"a\"]\n",
            )],
        ),
        from(
            &[],
            case(
                "no members left",
                "",
                &[(root, edited), (config, stale_config)],
            ),
        ),
        from(
            &[],
            case(
                "no members left, and nothing else in the file",
                "",
                &[(
                    root,
                    "[workspace]\n# managed by rwv\nmembers = [\"github/acme/lib\"]\n",
                )],
            ),
        ),
        from(&[], case("no members, nothing there", "", &[])),
    ]
}

impl Case {
    fn also(self, repos: &'static [(&'static str, &'static str)]) -> Self {
        from(repos, self)
    }

    fn manifest_text(&self) -> String {
        let mut text = String::from("history = \"linear\"\n[repositories]\n");
        for (path, role) in self.repos {
            text.push_str(&format!(
                "[repositories.\"{path}\"]\ntype = \"git\"\nurl = \"https://example.com/{path}.git\"\n\
                 branch = \"main\"\nrole = \"{role}\"\n"
            ));
        }
        format!("{text}[integrations.cargo-workspace]\n{}\n", self.settings)
    }

    fn in_weave<T>(&self, act: impl FnOnce(&Path, &IntegrationContext) -> T) -> T {
        let tmp = common::tempdir().unwrap();
        let root = &tmp.path().join("weave");
        let manifest = self.manifest_text();
        let files = self.files.iter().map(|(path, text)| (*path, text.as_str()));
        for (path, text) in files.chain([("projects/web/rwv.toml", manifest.as_str())]) {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let manifest = Manifest::from_toml_str(&manifest).unwrap();
        let project = ProjectName::new("web").unwrap();
        let session = WorkspaceSession::new(root);
        let cache = HashMap::new();
        let base = IntegrationContextBase::new(&session, &project, &cache, None);
        let config: &IntegrationConfig = &manifest.integrations["cargo-workspace"];
        act(root, &base.build_context(config, &manifest))
    }
}

/// Every entry under `dir`, by its path from there: a file's content, and
/// nothing for a directory.
fn held(dir: &Path) -> BTreeMap<String, Option<String>> {
    let mut all = BTreeMap::new();
    let mut open = vec![dir.to_path_buf()];
    while let Some(at) = open.pop() {
        for entry in std::fs::read_dir(&at).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(dir).unwrap().to_str().unwrap();
            let name = name.replace(std::path::MAIN_SEPARATOR, "/");
            if path.is_dir() {
                all.insert(format!("{name}/"), None);
                open.push(path);
            } else {
                all.insert(name, Some(std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    all
}

fn said<T>(root: &Path, outcome: anyhow::Result<T>) -> Option<String> {
    let error = format!("{:#}", outcome.err()?);
    let error = error.replace(root.to_str().unwrap(), "<root>");
    Some(error.replace(std::path::MAIN_SEPARATOR, "/"))
}

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Authored {
    error: Option<String>,
    files: BTreeMap<String, Option<String>>,
}

fn today() -> BTreeMap<String, Authored> {
    serde_json::from_str(include_str!("../fixtures/cargo/authored.json")).unwrap()
}

/// What `held(dir)` comes to once the drafted changes are made there.
fn as_planned(dir: &Path, files: &Draft) -> BTreeMap<String, Option<String>> {
    let mut all = held(dir);
    let name = |path: &Path| {
        let name = path.strip_prefix(dir).unwrap().to_str().unwrap();
        name.replace(std::path::MAIN_SEPARATOR, "/")
    };
    for change in files.changes() {
        let on_disk = std::fs::read(&change.path).ok();
        assert_eq!(on_disk, change.old, "{}", change.path.display());
        let name = name(&change.path);
        match change.new {
            Some(new) => all.insert(name, Some(String::from_utf8(new).unwrap())),
            None => all.remove(&name),
        };
    }
    for folder in files.folders() {
        let name = format!("{}/", name(&folder.path));
        match folder.stands {
            true => all.insert(name, None),
            false => all.remove(&name),
        };
    }
    all
}

#[test]
fn the_plan_is_what_activation_wrote_and_writes_nothing() {
    let mut today = today();
    for case in cases() {
        let today = today.remove(case.name).expect(case.name);
        case.in_weave(|root, ctx| {
            let project = root.join(PROJECT);
            let before = held(root);
            let mut files = Draft::default();
            let error = said(root, CargoWorkspace.draft_authored(ctx, &mut files));
            assert_eq!(held(root), before, "{}: planning wrote", case.name);
            let mut planned = as_planned(&project, &files);
            planned.remove("rwv.toml");
            let planned = Authored {
                error,
                files: planned,
            };
            assert_eq!(planned, today, "{}", case.name);

            let error = said(root, CargoWorkspace.activate(ctx));
            let mut written = held(&project);
            written.remove("rwv.toml");
            let written = Authored {
                error,
                files: written,
            };
            assert_eq!(written, today, "{}: written", case.name);

            let mut again = Draft::default();
            let _ = CargoWorkspace.draft_authored(ctx, &mut again);
            assert_eq!(again.changes(), [], "{}: a second run", case.name);
            assert_eq!(again.folders(), [], "{}: a second run", case.name);
        });
    }
    assert_eq!(today.keys().collect::<Vec<_>>(), Vec::<&String>::new());
}

#[test]
fn a_member_is_planned_as_its_caller_says_it_is_to_stand() {
    let case = from(WITH_SOURCES, case("given", "patch = \"derived\"", &[]));
    case.in_weave(|root, ctx| {
        let mut files = Draft::default();
        let app = package("app", "\n[dependencies]\nold = \"0.2\"\n");
        files.given(root.join("github/acme/app/Cargo.toml"), app.into_bytes());
        CargoWorkspace.draft_authored(ctx, &mut files).unwrap();
        let changes = files.changes();
        assert_eq!(changes.len(), 1, "{changes:?}");
        let made = String::from_utf8(changes[0].new.clone().unwrap()).unwrap();
        assert!(
            made.contains("old = { path = \"github/acme/old\" }"),
            "{made}"
        );
        assert!(!made.contains("tool = "), "{made}");
    });
}

/// A kill between the folder and its first file, or between the last file and
/// the folder, leaves the same thing: `.cargo` with nothing in it.
#[test]
fn an_empty_folder_a_kill_left_is_gone_or_filled_after_the_next_run() {
    let patched = "patch = \"committed-paths\"\npatch-surface = \"cargo-config\"";
    for (settings, stands) in [("", false), (patched, true)] {
        case("killed", settings, &[]).in_weave(|root, ctx| {
            let folder = root.join(PROJECT).join(".cargo");
            std::fs::create_dir_all(&folder).unwrap();
            CargoWorkspace.activate(ctx).unwrap();
            assert_eq!(folder.exists(), stands, "{settings}");
            assert_eq!(folder.join("config.toml").exists(), stands, "{settings}");
        });
    }
}

/// The links activation makes at the weave root before a hook runs, where
/// nothing stands in their place.
fn surface(root: &Path) {
    let config = root.join(PROJECT).join(".cargo/config.toml");
    let links = [
        ("Cargo.toml", "projects/web/Cargo.toml", true),
        ("Cargo.lock", "projects/web/Cargo.lock", true),
        (
            ".cargo/config.toml",
            "../projects/web/.cargo/config.toml",
            config.exists(),
        ),
    ];
    for (name, target, wanted) in links {
        let link = root.join(name);
        if wanted && link.symlink_metadata().is_err() {
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            create(Path::new(target), &link, LinkTarget::File).unwrap();
        }
    }
}

const APP_WITH_PIN: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
                            [dependencies]\nlib = { path = \"../lib\" }\npinnable = \"0.1\"\n";

/// Hold the lock step's plan to what the install hook then leaves on disk, in
/// a weave `more` has added to, and return the plan. crates.io is a folder
/// with two versions of `pinnable`, set in a config above the weave.
fn plan_then_lock(
    settings: &'static str,
    files: &[(&'static str, &str)],
    more: impl FnOnce(&Path),
) -> Draft {
    let mut all = vec![
        ("github/acme/lib/src/lib.rs", ""),
        ("github/acme/app/src/lib.rs", ""),
        ("github/acme/app/Cargo.toml", APP_WITH_PIN),
    ];
    all.extend(files);
    case("locked", settings, &all).in_weave(|root, ctx| {
        let above = root.parent().unwrap();
        common::write_local_crate_source(&above.join("source"), above, &["0.1.0", "0.1.1"]);
        more(root);

        let mut files = Draft::default();
        CargoWorkspace.draft_authored(ctx, &mut files).unwrap();
        let before = held(above);
        CargoWorkspace.draft_locked(ctx, &mut files).unwrap();
        assert_eq!(held(above), before, "planning wrote");
        let planned = as_planned(root, &files);

        CargoWorkspace.activate(ctx).unwrap();
        surface(root);
        CargoWorkspace.activate_hook(ctx).unwrap();
        let mut written = held(root);
        written.retain(|path, _| !root.join(path).is_symlink());
        if !planned.contains_key(".cargo/") {
            written.remove(".cargo/");
        }
        assert_eq!(planned, written);
        files
    })
}

fn changed(files: &Draft) -> Vec<String> {
    let changes = files.changes().into_iter();
    changes
        .map(|change| change.path.file_name().unwrap().to_str().unwrap().into())
        .collect()
}

fn planned_lock(files: &Draft) -> Option<String> {
    let mut changes = files.changes().into_iter();
    let lock = changes.find(|change| change.path.ends_with("Cargo.lock"))?;
    String::from_utf8(lock.new?).ok()
}

const FIRST_LOCK: [&str; 4] = [
    "Cargo.toml",
    "Cargo.lock",
    ".rwv-owned-digests",
    ".gitignore",
];

#[test]
fn a_first_lock_and_its_record_are_planned_as_the_hook_leaves_them() {
    if common::skip_without_tool("cargo") {
        return;
    }
    let files = plan_then_lock("", &[], |_| {});
    assert!(planned_lock(&files).unwrap().contains("0.1.1"));
    assert_eq!(changed(&files), FIRST_LOCK);
}

#[test]
fn a_lock_that_stands_keeps_its_pins_in_the_plan() {
    if common::skip_without_tool("cargo") {
        return;
    }
    let lock = |name: &str, more: &str| {
        format!("version = 3\n\n[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\n{more}")
    };
    let pinned = "source = \"registry+https://github.com/rust-lang/crates.io-index\"\n";
    let in_member = lock("pinnable", pinned);
    let files = plan_then_lock("", &[("github/acme/app/Cargo.lock", &in_member)], |_| {});
    let seeded = planned_lock(&files).unwrap();
    assert!(!seeded.contains("0.1.1"), "{seeded}");

    let stands = [("projects/web/Cargo.lock", seeded.as_str())];
    let files = plan_then_lock("", &stands, |_| {});
    assert_eq!(planned_lock(&files), None);

    let files = plan_then_lock("locked = true", &stands, |_| {});
    assert_eq!(planned_lock(&files), None);
}

#[test]
fn a_crate_outside_the_weave_is_found_and_recorded_by_the_plan() {
    if common::skip_without_tool("cargo") {
        return;
    }
    let app = APP_WITH_PIN.replace("../lib", "../../../../beside/lib");
    let files = plan_then_lock("", &[("github/acme/app/Cargo.toml", &app)], |root| {
        let beside = root.parent().unwrap().join("beside/lib");
        std::fs::create_dir_all(beside.join("src")).unwrap();
        std::fs::write(beside.join("src/lib.rs"), "").unwrap();
        let text = package("lib", "").replace("0.2.0", "7.7.7");
        std::fs::write(beside.join("Cargo.toml"), text).unwrap();
        let member = root.join("github/acme/lib/Cargo.toml");
        std::fs::write(member, package("other", "")).unwrap();
    });
    assert!(planned_lock(&files).unwrap().contains("7.7.7"));
    let record = files.changes().remove(2).new.unwrap();
    assert!(String::from_utf8(record).unwrap().contains("../beside/lib"));
}

#[test]
fn cargo_plans_with_the_config_that_is_to_stand() {
    if common::skip_without_tool("cargo") {
        return;
    }
    let patched = "patch = \"derived\"\npatch-surface = \"cargo-config\"";
    let app = APP_WITH_PIN.replace("lib = { path = \"../lib\" }", "lib = \"0.2\"");
    let files = plan_then_lock(patched, &[("github/acme/app/Cargo.toml", &app)], |_| {});
    assert!(changed(&files).contains(&"config.toml".to_owned()));
}

#[test]
fn a_lock_a_tool_left_at_the_root_is_planned_there_and_not_recorded() {
    if common::skip_without_tool("cargo") {
        return;
    }
    let files = plan_then_lock("", &[("Cargo.lock", "version = 3\n")], |_| {});
    assert_eq!(changed(&files), ["Cargo.toml", "Cargo.lock"]);
}

#[test]
fn a_lock_is_planned_for_the_members_its_caller_says_are_to_stand() {
    let sources = [
        ("github/acme/lib/src/lib.rs", ""),
        ("github/acme/app/src/lib.rs", ""),
    ];
    case("given", "", &sources).in_weave(|root, ctx| {
        let before = held(root);
        let mut files = Draft::default();
        let app = package("app", "").replace("0.2.0", "0.7.0");
        files.given(root.join("github/acme/app/Cargo.toml"), app.into_bytes());
        CargoWorkspace.draft_authored(ctx, &mut files).unwrap();
        CargoWorkspace.draft_locked(ctx, &mut files).unwrap();
        let lock = planned_lock(&files).unwrap();
        assert!(
            lock.contains("name = \"app\"\nversion = \"0.7.0\""),
            "{lock}"
        );
        assert!(
            lock.contains("name = \"lib\"\nversion = \"0.2.0\""),
            "{lock}"
        );
        assert_eq!(held(root), before);
    });
}

/// The refusal of a plan for two members, `app` and `lib`, made with a `cargo`
/// that is the shell script `cargo`: the test runs itself again with that one
/// first on `PATH`.
#[cfg(unix)]
fn refused_with_a_stand_in(this: common::TestName, cargo: &str, reason: &str) {
    const STAND_IN: &str = "RWV_TEST_STAND_IN_CARGO";
    if std::env::var_os(STAND_IN).is_some() {
        case("stand-in", "", &[]).in_weave(|_, ctx| {
            let mut files = Draft::default();
            CargoWorkspace.draft_authored(ctx, &mut files).unwrap();
            let refused = CargoWorkspace.draft_locked(ctx, &mut files).unwrap_err();
            let refused = format!("{refused:#}");
            assert!(refused.contains(reason), "{refused}");
        });
        return;
    }
    let bin = common::tempdir().unwrap();
    common::write_executable(&bin.path().join("cargo"), format!("#!/bin/sh\n{cargo}\n"));
    let mut path = vec![bin.path().to_owned()];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let out = common::cleared_env::command(std::env::current_exe().unwrap())
        .args(this.selector())
        .arg("--nocapture")
        .env("PATH", std::env::join_paths(path).unwrap())
        .env(STAND_IN, "1")
        .output()
        .unwrap();
    let said =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && said.contains("1 passed"), "{said}");
}

#[cfg(unix)]
#[test]
fn a_lock_that_leaves_a_member_out_is_no_plan_though_the_tool_says_it_succeeded() {
    refused_with_a_stand_in(
        common::test_name(
            a_lock_that_leaves_a_member_out_is_no_plan_though_the_tool_says_it_succeeded,
        ),
        r#"printf '[[package]]\nname = "app"\n' > Cargo.lock"#,
        "no entry for github/acme/lib,",
    );
}

#[cfg(unix)]
#[test]
fn a_lock_made_while_an_input_moved_is_no_plan() {
    refused_with_a_stand_in(
        common::test_name(a_lock_made_while_an_input_moved_is_no_plan),
        r#"printf '[[package]]\nname = "app"\n\n[[package]]\nname = "lib"\n' > Cargo.lock
echo >> projects/web/rwv.toml"#,
        "projects/web/rwv.toml",
    );
}

#[test]
fn in_a_repo_the_record_is_ignored_where_no_commit_sees_it() {
    if common::skip_without_tool("cargo") {
        return;
    }
    let init = |root: &Path| {
        common::git_in(&root.join(PROJECT), &["init", "-q"]);
    };
    let files = plan_then_lock("", &[], init);
    let last = files.changes().pop().unwrap().path;
    assert!(last.ends_with(".git/info/exclude"), "{}", last.display());
}
