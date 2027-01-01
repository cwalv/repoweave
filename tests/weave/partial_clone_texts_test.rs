//! What a command does where a member's clone lacks the contents of files it needs
//! (`git clone --filter=blob:none`): it fetches them once, before it writes anything.

use crate::common;
use crate::common::cli::{describe, run, succeed};
use common::git_in;
use std::path::{Path, PathBuf};
use std::process::{Child, Output, Stdio};

const APP: &str = "github/acme/app";
const LIB: &str = "github/acme/lib";
const PROJECT: &str = "projects/proj";
const CREATE: [&str; 5] = ["workweave", "create", "seat", "--project", "proj"];
/// Of `lib` as its pin has it, and nowhere before that.
const NEW: [&str; 3] = ["one", "two", "three"];

struct Weave {
    of: common::PushWorkspace,
}

impl Weave {
    /// `lib` lacks the contents that its pin brings, and stands one commit before it.
    fn new() -> Self {
        let repos = [(APP, "owned"), (LIB, "owned")];
        let weave = Self {
            of: common::build_workspace("proj", &repos),
        };
        let lib = weave.at(LIB);
        for name in NEW {
            std::fs::write(lib.join(name), format!("{name}\n")).unwrap();
        }
        git_in(&lib, &["add", "-A"]);
        git_in(&lib, &["commit", "-qm", "new files"]);
        git_in(&lib, &["push", "-q", "origin", "main"]);
        succeed(&["lock", "--commit"], weave.root());

        let (_, bare) = &weave.of.manifest_bares[1];
        git_in(bare, &["config", "uploadpack.allowFilter", "true"]);
        git_in(bare, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
        std::fs::remove_dir_all(&lib).unwrap();
        let (url, to) = (common::file_url(bare), lib.to_str().unwrap());
        let clone = ["clone", "-q", "--filter=blob:none", "--no-checkout"];
        git_in(weave.root(), &[&clone[..], &[&url, to]].concat());
        git_in(&lib, &["reset", "-q", "--hard", "HEAD~1"]);
        assert_eq!(weave.lacks(), NEW.len());
        weave.gives("");
        weave
    }

    fn root(&self) -> &Path {
        &self.of.workspace
    }

    fn at(&self, repo: &str) -> PathBuf {
        common::under(self.root(), repo)
    }

    fn beside(&self, name: &str) -> PathBuf {
        self.root().with_file_name(name)
    }

    fn seat(&self) -> PathBuf {
        self.beside(".workweaves").join("proj--seat")
    }

    /// Have who fetches into `lib` tell whether the workweave index was claimed then,
    /// and do `first`.
    fn gives(&self, first: &str) {
        let index = common::index_file_of(self.at(PROJECT));
        let claim = index.with_file_name("rwv-workweave-index.lock");
        let script = format!(
            "#!/bin/sh\n[ -e '{}' ] && echo claimed >> '{told}' || echo free >> '{told}'\n\
             {first}\nexec git-upload-pack \"$@\"\n",
            claim.display(),
            told = self.beside("told").display(),
        );
        let gives = self.beside("gives");
        let _ = std::fs::remove_file(&gives);
        common::write_executable(&gives, script);
        let key = "remote.origin.uploadpack";
        git_in(self.at(LIB), &["config", key, gives.to_str().unwrap()]);
    }

    fn told(&self) -> Vec<String> {
        let told = std::fs::read_to_string(self.beside("told")).unwrap_or_default();
        told.lines().map(str::to_owned).collect()
    }

    /// How many texts of its `main` at the remote `lib` lacks.
    fn lacks(&self) -> usize {
        let of = ["rev-list", "--objects", "--missing=print", "origin/main"];
        let told = git_in(self.at(LIB), &of);
        told.lines().filter(|line| line.starts_with('?')).count()
    }

    /// Every ref, checkout and record, and what each repo's status says.
    fn known(&self) -> Vec<String> {
        let of = |repo| {
            [
                &["for-each-ref"][..],
                &["worktree", "list", "--porcelain"],
                &["status", "--porcelain"],
                &["rev-parse", "HEAD"],
            ]
            .map(|args| git_in(self.at(repo), args))
        };
        let mut known: Vec<String> = [APP, LIB, PROJECT].into_iter().flat_map(of).collect();
        let index = common::index_file_of(self.at(PROJECT));
        known.push(std::fs::read_to_string(index).unwrap_or_default());
        known
    }

    fn is_whole(&self) {
        for repo in [APP, LIB, PROJECT] {
            let checkout = common::under(self.seat(), repo);
            assert_eq!(git_in(&checkout, &["status", "--porcelain"]), "", "{repo}");
            let on = git_in(&checkout, &["branch", "--show-current"]);
            assert_eq!(on, "proj--seat", "{repo}");
        }
        for name in NEW {
            let file = common::under(self.seat(), LIB).join(name);
            assert_eq!(common::read_normalized(file), format!("{name}\n"));
        }
    }

    /// Start `args`, and come back once its fetch hangs until [`goes_on`](Self::goes_on).
    /// Who fetches after it isn't kept.
    fn hanging(&self, args: &[&str]) -> Child {
        let [first, goes] = ["first", "goes"].map(|name| self.beside(name));
        self.gives(&format!(
            "if mkdir '{}' 2> /dev/null; then\n\
             n=0; while [ ! -e '{}' ] && [ $n -lt 1200 ]; do sleep 0.1; n=$((n + 1)); done\nfi",
            first.display(),
            goes.display()
        ));
        let mut typed = common::rwv_std();
        common::job::as_foreground_job(&mut typed);
        typed.args(args).current_dir(self.root());
        typed.stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = typed.spawn().unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !first.exists() {
            assert!(std::time::Instant::now() < until, "it fetched nothing");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        child
    }

    fn goes_on(&self, child: Child) -> Output {
        std::fs::write(self.beside("goes"), "").unwrap();
        child.wait_with_output().unwrap()
    }
}

#[test]
fn a_create_has_what_a_partial_clone_lacks_fetched_once_and_holds_nothing_meanwhile() {
    let weave = Weave::new();

    let said = describe(&succeed(&CREATE, weave.root()));

    assert_eq!(weave.told(), ["free"], "{said}");
    let lib = repoweave::path_spelling::native_relative(LIB);
    let line = format!(
        "rwv: fetching 3 texts that {}, a partial clone, lacks",
        lib.display()
    );
    assert_eq!(said.matches(&line).count(), 1, "{said}");
    weave.is_whole();
}

#[test]
fn a_create_whose_texts_do_not_come_writes_nothing_and_says_what_git_said() {
    let weave = Weave::new();
    let (_, bare) = &weave.of.manifest_bares[1];
    let away = bare.with_extension("away");
    std::fs::rename(bare, &away).unwrap();
    let before = weave.known();

    let out = run(&CREATE, weave.root());

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(
        said.contains("isn't in this partial clone, nor 2 more"),
        "{said}"
    );
    assert!(
        said.contains("does not appear to be a git repository"),
        "{said}"
    );
    assert!(!weave.seat().exists(), "{said}");
    assert_eq!(weave.known(), before, "{said}");

    std::fs::rename(&away, bare).unwrap();
    let (_, line) = said.split_once("has git fetch it: git ").unwrap();
    let line = line.lines().next().unwrap();
    let words = line.split_whitespace().map(|word| word.trim_matches('\''));
    let typed = common::git().args(words).output().unwrap();
    assert!(typed.status.success(), "{line}: {typed:?}");
    assert_eq!(weave.lacks(), 0, "{line}");
}

#[cfg(unix)]
#[test]
fn the_same_workweave_made_by_another_while_texts_are_fetched_is_not_written_over() {
    let weave = Weave::new();
    let first = weave.hanging(&CREATE);
    succeed(&CREATE, weave.root());
    weave.is_whole();
    let after_the_other = weave.known();

    let out = weave.goes_on(first);

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains("is at") && said.contains("already"), "{said}");
    assert_eq!(weave.known(), after_the_other, "{said}");
    weave.is_whole();
}

#[cfg(unix)]
#[test]
fn another_workweave_made_while_texts_are_fetched_stays_recorded() {
    let weave = Weave::new();
    let first = weave.hanging(&CREATE);
    succeed(&["workweave", "create", "other"], weave.root());

    let out = weave.goes_on(first);

    assert!(out.status.success(), "{}", describe(&out));
    weave.is_whole();
    let listed = describe(&succeed(&["workweave", "list"], weave.root()));
    for name in ["proj--seat", "proj--other"] {
        assert!(listed.contains(name), "{listed}");
    }
}

#[cfg(unix)]
#[test]
fn a_create_interrupted_while_texts_are_fetched_has_written_nothing() {
    let weave = Weave::new();
    let before = weave.known();
    let first = weave.hanging(&CREATE);

    common::job::interrupt_foreground_job(&first);
    let out = first.wait_with_output().unwrap();

    let said = describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(!weave.seat().exists(), "{said}");
    assert_eq!(weave.known(), before, "{said}");
    std::fs::write(weave.beside("goes"), "").unwrap();
    let said = describe(&succeed(&CREATE, weave.root()));
    assert!(!said.contains("cut short"), "{said}");
    weave.is_whole();
}

#[cfg(unix)]
#[test]
fn what_another_command_set_while_texts_are_fetched_is_kept_by_a_setter() {
    let weave = Weave::new();
    let tip = git_in(weave.at(LIB), &["rev-parse", "origin/main"]);
    let pin = ["member", "pin", LIB, &tip, "--commit"];
    let first = weave.hanging(&pin);
    let set_role = ["member", "set-role", APP, "reference"];
    succeed(&set_role, weave.root());

    let out = weave.goes_on(first);

    let said = describe(&out);
    assert!(out.status.success(), "{said}");
    let project = weave.at(PROJECT);
    let manifest = std::fs::read_to_string(project.join("rwv.toml")).unwrap();
    assert!(manifest.contains("reference"), "{said}: {manifest}");
    let lock = git_in(&project, &["show", "HEAD:rwv.lock"]);
    assert!(lock.contains(&tip), "{said}: {lock}");
    let edited = git_in(&project, &["diff", "--name-only", "HEAD"]);
    assert_eq!(edited, "rwv.toml", "{said}");
    assert_eq!(git_in(weave.at(LIB), &["rev-parse", "HEAD"]), tip, "{said}");
    assert_eq!(git_in(weave.at(LIB), &["status", "--porcelain"]), "");
}

#[test]
fn a_switch_has_what_a_partial_clone_lacks_fetched_once() {
    let weave = Weave::new();
    let lib = weave.at(LIB);
    let before_the_pin = ["branch", "create", "feat", "--at", "HEAD~1"];
    succeed(&before_the_pin, weave.root());
    assert_eq!(git_in(&lib, &["branch", "--show-current"]), "feat");
    assert_eq!(weave.told(), Vec::<String>::new());

    succeed(&["switch", "main"], weave.root());

    assert_eq!(weave.told(), ["free"]);
    assert_eq!(git_in(&lib, &["branch", "--show-current"]), "main");
    assert_eq!(git_in(&lib, &["status", "--porcelain"]), "");
    assert_eq!(common::read_normalized(lib.join("one")), "one\n");
}
