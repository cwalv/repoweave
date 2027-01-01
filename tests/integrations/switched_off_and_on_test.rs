//! An integration that is switched off takes its part of a file along, and has it
//! back once it's on again: only what a person put there is called theirs.
#![cfg(unix)]

use super::setter_tool_work_test::{Weave, CONFIG, LIB, LOCK, MAKES_THE_LOCK};
use crate::common::{self, cli::describe, git_in};

const CODE: &str = "proj.code-workspace";
const WRAPPER: &str = "sccache";
const PACKAGE: (&str, &str) = ("package.json", "{\"name\": \"lib\"}\n");
const PYPROJECT: &str = "[project]\nname = \"lib\"\nversion = \"0.1.0\"\n";

struct Switched {
    integration: &'static str,
    /// The file that it has a part of.
    part: &'static str,
    /// What the member has for it, by name and text.
    member_has: Option<(&'static str, &'static str)>,
    /// Its tool, and what that does.
    tool: (&'static str, &'static str),
}

const fn cargo(part: &'static str) -> Switched {
    Switched {
        integration: "cargo-workspace",
        part,
        member_has: None,
        tool: ("cargo", MAKES_THE_LOCK),
    }
}

const EACH: [Switched; 7] = [
    cargo("Cargo.toml"),
    cargo(CONFIG),
    Switched {
        integration: "npm-workspaces",
        part: "package.json",
        member_has: Some(PACKAGE),
        tool: ("npm", "echo '{}' > package-lock.json"),
    },
    Switched {
        integration: "pnpm-workspaces",
        part: "pnpm-workspace.yaml",
        member_has: Some(PACKAGE),
        tool: (
            "pnpm",
            "[ \"$1\" = --version ] && echo 12.0.0 || echo made > pnpm-lock.yaml",
        ),
    },
    Switched {
        integration: "uv-workspace",
        part: "pyproject.toml",
        member_has: Some(("pyproject.toml", PYPROJECT)),
        tool: ("uv", "echo 'version = 1' > uv.lock"),
    },
    Switched {
        integration: "go-work",
        part: "go.work",
        member_has: Some(("go.mod", "module example.com/lib\n\ngo 1.21\n")),
        tool: ("go", ""),
    },
    Switched {
        integration: "vscode-workspace",
        part: CODE,
        member_has: None,
        tool: ("code", ""),
    },
];

impl Switched {
    fn on(&self) -> Weave {
        let weave = Weave::new();
        let (tool, does) = self.tool;
        weave.tool(tool, does);
        if let Some((name, text)) = self.member_has {
            let lib = weave.w.workspace.join(LIB);
            std::fs::write(lib.join(name), text).unwrap();
            git_in(&lib, &["add", "-A"]);
            git_in(&lib, &["commit", "-q", "-m", name]);
            weave.done(&["lock", "--commit"]);
        }
        if self.integration == "pnpm-workspaces" {
            weave.done(&["integration", "set-enabled", "npm-workspaces", "false"]);
        }
        if self.part == CONFIG {
            weave.tool(WRAPPER, "");
            let (set, value) = ("rustc-wrapper", format!("{WRAPPER:?}"));
            weave.done(&["integration", "set", self.integration, set, &value]);
        }
        self.switched(&weave, "true");
        weave
    }

    #[track_caller]
    fn switched(&self, weave: &Weave, on: &str) {
        let said = weave.done(&["integration", "set-enabled", self.integration, on]);
        for word in ["[warning]", "of yours", "restore-point"] {
            assert!(!said.contains(word), "{} {on}: {said}", self.integration);
        }
        let has_it = self.text(weave).contains(self.names());
        assert_eq!(has_it, on == "true", "{}: {said}", self.part);
        let left = weave.git(&["status", "--porcelain"]);
        assert_eq!(left, "", "{} {on}: {said}", self.integration);
    }

    /// What rwv's part of the file has in it.
    fn names(&self) -> &'static str {
        match self.part {
            CONFIG => WRAPPER,
            CODE => "(primary)",
            _ => LIB,
        }
    }

    fn text(&self, weave: &Weave) -> String {
        std::fs::read_to_string(weave.project().join(self.part)).unwrap_or_default()
    }
}

#[test]
fn a_part_that_went_with_its_integration_is_rwvs_again_once_it_is_on() {
    for it in EACH {
        let weave = it.on();
        for on in ["false", "true", "false", "true"] {
            it.switched(&weave, on);
        }
    }
}

#[test]
fn a_part_that_a_person_put_there_while_it_was_off_is_kept_and_named() {
    for it in [cargo("Cargo.toml"), cargo(CONFIG)] {
        let weave = it.on();
        let theirs = it.text(&weave).replace(it.names(), "github/acme/mine");
        it.switched(&weave, "false");
        let file = weave.project().join(it.part);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, &theirs).unwrap();

        let out = weave.run(&["integration", "set-enabled", it.integration, "true"]);

        let said = describe(&out);
        if it.part == CONFIG {
            assert_eq!(out.status.code(), Some(3), "{said}");
            let named = format!("rwv's part of {CONFIG} is left as it stands");
            assert!(said.contains(&named) && said.contains("mine"), "{said}");
            assert_eq!(it.text(&weave), theirs, "{said}");
        } else {
            assert_eq!(out.status.code(), Some(0), "{}: {said}", it.part);
            let named = format!("the part of {} that was marked by hand", it.part);
            assert!(said.contains(&named), "{said}");
            let (_, kept) = said.split_once("kept as restore point ").expect(&said);
            let (kept, _) = kept.split_once(' ').unwrap();
            let refs = weave.git(&["for-each-ref", "--format=%(refname)"]);
            let mut refs = refs.lines();
            let kept = refs.find(|name| name.ends_with(kept)).expect(&said);
            let text = weave.git(&["show", &format!("{kept}:{}", it.part)]);
            assert_eq!(text.trim(), theirs.trim(), "{said}");
        }
    }
}

#[test]
fn the_lock_that_cargo_made_is_committed_though_each_weave_has_a_config_of_its_own() {
    let weave = cargo(CONFIG).on();
    assert_eq!(weave.git(&["ls-files", LOCK, CONFIG]), LOCK);
    let extra = weave.w.workspace.parent().unwrap().join("up/extra");
    std::fs::create_dir_all(&extra).unwrap();
    let package = "[package]\nname = \"extra\"\nversion = \"0.1.0\"\n";
    std::fs::write(extra.join("Cargo.toml"), package).unwrap();
    git_in(&extra, &["init", "-q", "-b", "main"]);
    git_in(&extra, &["add", "-A"]);
    git_in(&extra, &["commit", "-q", "-m", "a crate"]);

    let added = weave.done(&["member", "add", &common::file_url(&extra)]);

    let (_, member) = added.split_once("Added '").expect(&added);
    let (member, _) = member.split_once('\'').unwrap();
    let is_committed_with_it = |said: &str| {
        assert_eq!(weave.git(&["status", "--porcelain"]), "", "{said}");
        let committed = weave.git(&["show", &format!("HEAD:{LOCK}")]);
        assert_eq!(committed.trim(), weave.lock().trim(), "{said}");
        committed.contains(member)
    };
    assert!(is_committed_with_it(&added), "{added}");

    let removed = weave.done(&["member", "remove", member]);

    assert!(!is_committed_with_it(&removed), "{removed}");
}
