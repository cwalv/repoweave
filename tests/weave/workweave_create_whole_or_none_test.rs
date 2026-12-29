//! `rwv workweave create` makes a whole workweave or none, also where it is
//! killed, where a member refuses, and where several run at once.

use crate::common;
use crate::common::cli::{describe, run, succeed};
use std::path::{Path, PathBuf};

const APP: &str = "github/acme/app";
const LIB: &str = "github/acme/lib";
const DOC: &str = "github/acme/doc";
const PROJECT: &str = "projects/proj";
const REPOS: [&str; 4] = [APP, LIB, DOC, PROJECT];
const CREATE: [&str; 5] = ["workweave", "create", "seat", "--project", "proj"];
const SECRET: &str = "MARKERWORDOFTHEPERSON";

struct Weave {
    of: common::PushWorkspace,
}

impl Weave {
    /// A feature's three roles, and a `.env` that is copied.
    fn new() -> Self {
        let repos = [(APP, "owned"), (LIB, "owned"), (DOC, "reference")];
        let weave = Self {
            of: common::build_workspace("proj", &repos),
        };
        weave.adds_to_manifest("\n[workweave]\ncopy = [\".env\"]\n");
        std::fs::write(weave.store(".env"), format!("KEY={SECRET}\n")).unwrap();
        weave
    }

    fn adds_to_manifest(&self, text: &str) {
        let project = self.store(PROJECT);
        let at = project.join("rwv.toml");
        let manifest = std::fs::read_to_string(&at).unwrap();
        std::fs::write(at, manifest + text).unwrap();
        common::git_in(&project, &["commit", "-qam", "more of the manifest"]);
    }

    fn store(&self, repo: &str) -> PathBuf {
        common::under(&self.of.workspace, repo)
    }

    fn seat(&self, name: &str) -> PathBuf {
        let beside = self.of.workspace.parent().unwrap();
        common::under(beside, &format!(".workweaves/proj--{name}"))
    }

    /// Every ref, checkout and index entry that the clones know of.
    fn known(&self) -> Vec<String> {
        let mut known: Vec<String> = REPOS
            .iter()
            .flat_map(|repo| {
                let of = |args: &[&str]| common::git_in(self.store(repo), args);
                [
                    of(&["for-each-ref"]),
                    of(&["worktree", "list", "--porcelain"]),
                ]
            })
            .collect();
        let index = common::index_file_of(self.store(PROJECT));
        known.push(std::fs::read_to_string(index).unwrap_or_default());
        known
    }

    fn assert_whole(&self, name: &str) {
        let seat = self.seat(name);
        for repo in REPOS {
            let checkout = common::under(&seat, repo);
            let status = common::git_in(&checkout, &["status", "--porcelain"]);
            assert_eq!(status, "", "{repo}");
            let on = common::git_in(&checkout, &["branch", "--show-current"]);
            let branch = format!("proj--{name}");
            assert_eq!(on, if repo == DOC { "" } else { &branch }, "{repo}");
        }
        let copied = std::fs::read_to_string(seat.join(".env")).unwrap();
        assert!(copied.contains(SECRET), "{copied}");
        let project = common::under(&seat, PROJECT);
        let state = ["rev-parse", "--git-path", "rwv-workspace-state"];
        let state = common::git_in(&project, &state);
        assert!(project.join(&state).is_file(), "{state}");
    }
}

#[test]
fn a_create_that_one_member_refuses_leaves_nothing_anywhere() {
    let weave = Weave::new();
    let lib = weave.store(LIB);
    let mine = ["commit", "-q", "--allow-empty", "-m", "mine"];
    common::git_in(&lib, &["switch", "-qc", "proj--seat"]);
    common::git_in(&lib, &mine);
    common::git_in(&lib, &["switch", "-q", "main"]);
    let before = weave.known();

    let out = run(&CREATE, &weave.of.workspace);

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains("name exists"), "{said}");
    assert!(weave.seat("seat").symlink_metadata().is_err(), "{said}");
    assert_eq!(weave.known(), before, "{said}");
}

/// The create dies as git has made the branch in `lib`, when some repos have
/// theirs and others do not.
#[cfg(unix)]
#[test]
fn a_create_killed_between_two_members_is_ended_and_the_same_line_does_the_rest() {
    use std::os::unix::process::ExitStatusExt;
    let weave = Weave::new();
    let hook = weave.store(LIB).join(".git/hooks/reference-transaction");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let gits_parent = "\"$(ps -o ppid= -p $PPID | tr -d ' ')\"";
    let kills = common::ends_its_own::ends_its_own(gits_parent, "rwv");
    let script = format!(
        "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\ngrep -q refs/heads/proj--seat || exit 0\n\
         rm -f \"$0\"\n{kills}\n"
    );
    common::write_executable(&hook, script);
    let killed = run(&CREATE, &weave.of.workspace);
    assert_eq!(killed.status.signal(), Some(9), "{}", describe(&killed));

    let ended = describe(&succeed(&["lock"], &weave.of.workspace));
    assert!(ended.contains("was cut short"), "{ended}");
    assert!(ended.contains("rwv workweave create seat"), "{ended}");
    assert!(
        records_a_target(&weave.store(PROJECT), "proj--seat"),
        "{ended}"
    );
    assert!(!weave.seat("seat").join(".env").exists(), "{ended}");
    let again = describe(&succeed(&CREATE, &weave.of.workspace));

    assert!(again.contains("which it has now"), "{again}");
    weave.assert_whole("seat");
    let once_more = describe(&succeed(&CREATE, &weave.of.workspace));
    assert!(once_more.contains("returned as it is"), "{once_more}");
}

/// What is typed again after a kill keeps what a person wrote in the meantime.
#[test]
fn a_file_of_a_persons_where_a_copy_goes_is_taken_only_by_the_first_run() {
    let weave = Weave::new();
    succeed(&CREATE, &weave.of.workspace);
    let seat = weave.seat("seat");
    std::fs::write(seat.join(".env"), "the person's\n").unwrap();
    let project = common::under(&seat, PROJECT);
    let state = ["rev-parse", "--git-path", "rwv-workspace-state"];
    let state = common::git_in(&project, &state);
    std::fs::remove_file(project.join(state)).unwrap();

    let said = describe(&succeed(&CREATE, &weave.of.workspace));

    assert!(said.contains("the primary's was not copied"), "{said}");
    let stands = std::fs::read_to_string(seat.join(".env")).unwrap();
    assert_eq!(stands, "the person's\n");
}

#[test]
fn the_text_of_a_copied_file_is_in_no_store_and_its_mode_comes_with_it() {
    let weave = Weave::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mine = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(weave.store(".env"), mine).unwrap();
    }

    succeed(&CREATE, &weave.of.workspace);

    let copied = weave.seat("seat").join(".env");
    assert!(holds(&std::fs::read(&copied).unwrap()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&copied).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    for repo in REPOS {
        let every = ["cat-file", "--batch-all-objects", "--batch"];
        let objects = common::git()
            .args(every)
            .current_dir(weave.store(repo))
            .output()
            .unwrap();
        assert!(objects.status.success() && !objects.stdout.is_empty());
        assert!(!holds(&objects.stdout), "{repo}");
    }
}

fn holds(bytes: &[u8]) -> bool {
    let word = SECRET.as_bytes();
    bytes.windows(word.len()).any(|window| window == word)
}

#[test]
fn three_creates_at_once_make_three_whole_workweaves() {
    let weave = Weave::new();
    let names = ["one", "two", "three"];

    let running = names.map(|name| {
        let typed = ["workweave", "create", name, "--project", "proj"];
        common::rwv_std()
            .args(typed)
            .current_dir(&weave.of.workspace)
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    });

    for (name, child) in names.iter().zip(running) {
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{name}: {}", describe(&out));
        weave.assert_whole(name);
        assert!(records_a_target(
            &weave.store(PROJECT),
            &format!("proj--{name}")
        ));
    }
    let index = common::index_file_of(weave.store(PROJECT));
    let index = std::fs::read_to_string(index).unwrap();
    assert!(
        names
            .iter()
            .all(|name| index.contains(&format!("\"{name}\""))),
        "{index}"
    );
}

fn records_a_target(project: &Path, branch: &str) -> bool {
    let listed = describe(&succeed(&["branch", "list"], project));
    let mut lines = listed.lines();
    lines.any(|line| line.contains(branch) && line.contains("main"))
}

/// The seat begins at the commit it was made from: rwv commits nothing in it.
#[test]
fn a_committed_file_that_each_weave_makes_for_itself_is_named_once_and_stays() {
    let weave = Weave::new();
    let (lib, project) = (weave.store(LIB), weave.store(PROJECT));
    weave.adds_to_manifest("\n[integrations.cargo-workspace]\nrustc-wrapper = \"env\"\n");
    std::fs::create_dir(lib.join("src")).unwrap();
    std::fs::write(lib.join("src/lib.rs"), "").unwrap();
    let package = "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n";
    std::fs::write(lib.join("Cargo.toml"), package).unwrap();
    common::git_in(&lib, &["add", "-A"]);
    common::git_in(&lib, &["commit", "-qm", "a package"]);
    succeed(&["lock", "--commit"], &weave.of.workspace);
    std::fs::create_dir_all(project.join(".cargo")).unwrap();
    std::fs::write(project.join(".cargo/config.toml"), "# committed\n").unwrap();
    common::git_in(&project, &["add", "-f", ".cargo/config.toml"]);
    common::git_in(&project, &["commit", "-qm", "what each weave makes"]);

    let typed = [&CREATE[..], &["--no-materialize"]].concat();
    let said = describe(&succeed(&typed, &weave.of.workspace));

    let named = said.matches("is committed, though each weave makes its own");
    assert_eq!(named.count(), 1, "{said}");
    assert!(
        said.contains("git rm --cached .cargo/config.toml"),
        "{said}"
    );
    let head = |at: &Path| common::git_in(at, &["rev-parse", "HEAD"]);
    let seat = common::under(weave.seat("seat"), PROJECT);
    assert_eq!(head(&seat), head(&project), "{said}");
    let stands = std::fs::read_to_string(seat.join(".cargo/config.toml")).unwrap();
    assert_eq!(stands.trim_end(), "# committed");
}
