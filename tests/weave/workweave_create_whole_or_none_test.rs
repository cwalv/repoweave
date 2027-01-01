//! `rwv workweave create` makes a whole workweave or none, also where it is
//! killed, where a member refuses, where several run at once and whatever a
//! person's `post-checkout` hooks do.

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

    /// Have `deeds` run in each checkout of `repo` that is made, by a shell that no
    /// variable of git's reaches.
    fn once_made(&self, repo: &str, deeds: &str) {
        let hook = self.store(repo).join(".git/hooks/post-checkout");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        let script = format!("#!/bin/sh\nunset $(git rev-parse --local-env-vars)\n{deeds}\n");
        common::write_executable(&hook, script);
    }

    /// A package in `lib` that is pinned, and a file for cargo that each weave
    /// makes for itself.
    fn with_a_package(&self) {
        let lib = self.store(LIB);
        self.adds_to_manifest("\n[integrations.cargo-workspace]\nrustc-wrapper = \"env\"\n");
        std::fs::create_dir(lib.join("src")).unwrap();
        std::fs::write(lib.join("src/lib.rs"), "").unwrap();
        let package = "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n";
        std::fs::write(lib.join("Cargo.toml"), package).unwrap();
        common::git_in(&lib, &["add", "-A"]);
        common::git_in(&lib, &["commit", "-qm", "a package"]);
        succeed(&["lock", "--commit"], &self.of.workspace);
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

/// The create dies in the hook that git would have run last of `lib`, when all
/// checkouts stand and nothing of what belongs in them does.
#[cfg(unix)]
#[test]
fn a_create_killed_by_a_post_checkout_is_named_with_its_line_which_does_the_rest() {
    use std::os::unix::process::ExitStatusExt;
    let weave = Weave::new();
    weave.with_a_package();
    let made = "projects/proj/.cargo/config.toml";
    let typed = [&CREATE[..], &["--no-materialize"]].concat();
    let fixed = describe(&run(&["doctor", "--fix"], &weave.of.workspace));
    assert!(weave.store(made).is_file(), "{fixed}");
    common::git_in(weave.store(PROJECT), &["add", "-A"]);
    common::git_in(
        weave.store(PROJECT),
        &["commit", "-qm", "what is generated"],
    );
    let gits_parent = "\"$(ps -o ppid= -p $PPID | tr -d ' ')\"";
    let kills = common::ends_its_own::ends_its_own(gits_parent, "rwv");
    weave.once_made(LIB, &kills);
    let killed = run(&typed, &weave.of.workspace);
    assert_eq!(killed.status.signal(), Some(9), "{}", describe(&killed));
    let seat = weave.seat("seat");

    let named = describe(&succeed(&["lock"], &weave.of.workspace));

    assert!(named.contains("was cut short"), "{named}");
    let line = "rwv workweave create seat --no-materialize";
    assert!(named.lines().any(|it| it.trim() == line), "{named}");
    let hook = format!("hook run post-checkout -- {}", "0".repeat(40));
    assert!(named.contains(&hook), "{named}");
    assert!(!seat.join(".env").exists() && !seat.join(made).exists());
    let again = describe(&succeed(&typed, &weave.of.workspace));
    assert!(again.contains("which it has now"), "{again}");
    weave.assert_whole("seat");
    let text = |root: &Path| std::fs::read_to_string(common::under(root, made)).unwrap();
    assert_eq!(text(&seat), text(&weave.of.workspace), "{again}");
    let after = describe(&succeed(&["lock"], &weave.of.workspace));
    assert!(!after.contains("cut short"), "{after}");
}

#[cfg(unix)]
#[test]
fn a_post_checkout_that_says_no_leaves_the_workweave_whole_and_is_named_with_its_line() {
    for refuses in [LIB, PROJECT] {
        let weave = Weave::new();
        let ran = weave.of.workspace.with_file_name("ran");
        for repo in REPOS {
            let ends = if repo == refuses { "exit 7" } else { "" };
            weave.once_made(repo, &format!("echo {repo} >> '{}'\n{ends}", ran.display()));
        }

        let out = run(&CREATE, &weave.of.workspace);

        let said = describe(&out);
        assert_eq!(out.status.code(), Some(3), "{said}");
        weave.assert_whole("seat");
        let ran = || {
            let ran = std::fs::read_to_string(&ran).unwrap();
            let mut ran: Vec<String> = ran.lines().map(str::to_owned).collect();
            ran.sort();
            ran
        };
        let mut once_each = REPOS.map(str::to_owned).to_vec();
        once_each.sort();
        assert_eq!(ran(), once_each, "{said}");
        let checkout = common::under(weave.seat("seat"), refuses);
        let named = format!("run the post-checkout hook in {}: ", checkout.display());
        assert_eq!(said.matches(&named).count(), 1, "{said}");
        let its = format!("git -C {} hook run post-checkout", checkout.display());
        let line = said.lines().find(|line| line.trim().starts_with(&its));
        let line = line.unwrap_or_else(|| panic!("no line runs it again:\n{said}"));
        let mut typed = common::git();
        typed.args(line.split_whitespace().skip(1));
        assert_eq!(typed.status().unwrap().code(), Some(7), "{line}");
        assert_eq!(ran().len(), REPOS.len() + 1, "{line}");
    }
}

/// An agent runtime that starts the create as its hook takes any other status for
/// a workweave that wasn't made.
#[cfg(unix)]
#[test]
fn a_create_in_hook_mode_hands_over_the_workweave_though_a_post_checkout_says_no() {
    let weave = Weave::new();
    weave.once_made(LIB, "exit 7");
    let typed = [&["workweave", "--hook-mode"], &CREATE[1..]].concat();

    let out = succeed(&typed, &weave.of.workspace);

    let said = describe(&out);
    let handed = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(handed.trim_end(), weave.seat("seat").to_str().unwrap());
    assert!(said.contains("run the post-checkout hook in "), "{said}");
}

#[test]
fn what_a_post_checkout_makes_in_its_checkout_stays() {
    let weave = Weave::new();
    let pin = common::git_in(weave.store(LIB), &["rev-parse", "HEAD"]);
    let deeds = "echo theirs > theirs && git add theirs && git commit -qm theirs\n\
                 echo edited > theirs\ngit init -q inner\nexit 7";
    weave.once_made(LIB, deeds);

    let out = run(&CREATE, &weave.of.workspace);

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(3), "{said}");
    let lib = common::under(weave.seat("seat"), LIB);
    let git = |args: &[&str]| common::git_in(&lib, args);
    assert_eq!(git(&["branch", "--show-current"]), "proj--seat", "{said}");
    assert_eq!(git(&["rev-parse", "HEAD~1"]), pin, "{said}");
    assert_eq!(git(&["log", "-1", "--format=%s"]), "theirs", "{said}");
    let edited = std::fs::read_to_string(lib.join("theirs")).unwrap();
    assert_eq!(edited.trim_end(), "edited", "{said}");
    assert!(lib.join("inner/.git").is_dir(), "{said}");
}

/// The hook's own `rwv` would wait for good for a claim of the create's.
#[cfg(unix)]
#[test]
fn a_post_checkout_can_run_an_rwv_that_changes_the_workweaves() {
    let weave = Weave::new();
    let to = weave.of.workspace.with_file_name("elsewhere");
    let deeds = format!(
        "'{}' -C '{}' workweave set-default-create-basedir '{}' &\nruns=$!\n\
         for _ in $(seq 300); do kill -0 $runs 2>/dev/null || break; sleep 0.1; done\n\
         kill -9 $runs 2>/dev/null && exit 9\nwait $runs",
        common::rwv_binary().display(),
        weave.of.workspace.display(),
        to.display()
    );
    weave.once_made(PROJECT, &deeds);

    let said = describe(&succeed(&CREATE, &weave.of.workspace));

    weave.assert_whole("seat");
    let index = common::index_file_of(weave.store(PROJECT));
    let index = std::fs::read_to_string(index).unwrap();
    let both = index.contains("elsewhere") && index.contains("\"seat\"");
    assert!(both, "{index}\n{said}");
}

/// The files of each of two members are written only once the other's are being.
#[cfg(unix)]
#[test]
fn the_checkouts_of_several_members_are_laid_side_by_side() {
    let weave = Weave::new();
    let place = weave.of.workspace.parent().unwrap();
    for (own, other) in [(APP, LIB), (LIB, APP)] {
        let clone = weave.store(own);
        std::fs::write(clone.join(".gitattributes"), "filtered filter=waits\n").unwrap();
        std::fs::write(clone.join("filtered"), "text\n").unwrap();
        common::git_in(&clone, &["add", "-A"]);
        common::git_in(&clone, &["commit", "-qm", "a filtered file"]);
        let [here, there] = [own, other].map(|repo| place.join(repo.replace('/', "-")));
        let smudge = format!(
            "touch '{}'; for _ in $(seq 200); do [ -e '{}' ] && exec cat; sleep 0.1; done; exit 1",
            here.display(),
            there.display()
        );
        let set = |key: &str, to: &str| {
            common::git_in(&clone, &["config", &format!("filter.waits.{key}"), to])
        };
        set("smudge", &smudge);
        set("clean", "cat");
        set("required", "true");
    }
    succeed(&["lock", "--commit"], &weave.of.workspace);

    succeed(&CREATE, &weave.of.workspace);

    weave.assert_whole("seat");
}

/// Written while the files of the new checkouts are, by a filter of `lib`'s: the
/// create has looked by then. It looks again, since the records moved too.
#[cfg(unix)]
#[test]
fn a_lock_committed_in_the_parent_meanwhile_is_not_the_new_workweaves() {
    let weave = Weave::new();
    let (lib, project) = (weave.store(LIB), weave.store(PROJECT));
    std::fs::write(lib.join(".gitattributes"), "filtered filter=slow\n").unwrap();
    std::fs::write(lib.join("filtered"), "text\n").unwrap();
    common::git_in(&lib, &["add", "-A"]);
    common::git_in(&lib, &["commit", "-qm", "the pin"]);
    succeed(&["lock", "--commit"], &weave.of.workspace);
    let head = |at: &Path| common::git_in(at, &["rev-parse", "HEAD"]);
    let (pin, start) = (head(&lib), head(&project));
    let mine = ["commit", "-q", "--allow-empty", "-m", "after the pin"];
    common::git_in(&lib, &mine);
    let after = head(&lib);
    let smudge = weave.of.workspace.with_file_name("smudge");
    let script = format!(
        "#!/bin/sh\nunset $(git rev-parse --local-env-vars)\ncd '{}' || exit 1\n\
         if ! grep -q {after} rwv.lock; then\n  sed s/{pin}/{after}/ rwv.lock > saved && \
         mv saved rwv.lock && git commit -qam 'a newer pin' >&2\n  \
         git update-ref refs/heads/rwv-records \\\n    \
         \"$(git commit-tree -p rwv-records -m moved 'rwv-records^{{tree}}')\"\nfi\nexec cat\n",
        project.display()
    );
    common::write_executable(&smudge, script);
    let smudge = smudge.to_str().unwrap();
    common::git_in(&lib, &["config", "filter.slow.smudge", smudge]);

    let said = describe(&succeed(&CREATE, &weave.of.workspace));

    assert_ne!(
        head(&project),
        start,
        "the lock was saved meanwhile: {said}"
    );
    let seat = weave.seat("seat");
    assert_eq!(head(&common::under(&seat, LIB)), pin, "{said}");
    assert_eq!(head(&common::under(&seat, PROJECT)), start, "{said}");
    weave.assert_whole("seat");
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

#[test]
fn a_create_whose_tool_ran_is_through_and_neither_it_nor_the_next_command_says_otherwise() {
    let weave = Weave::new();
    weave.with_a_package();
    let fixed = describe(&run(&["doctor", "--fix"], &weave.of.workspace));
    let project = weave.store(PROJECT);
    common::git_in(&project, &["add", "Cargo.toml"]);
    common::git_in(&project, &["commit", "-qm", "what is generated"]);
    assert!(!project.join("Cargo.lock").exists(), "{fixed}");

    let said = describe(&succeed(&CREATE, &weave.of.workspace));

    let lock = common::under(weave.seat("seat"), PROJECT).join("Cargo.lock");
    assert!(lock.is_file(), "cargo didn't run: {said}");
    assert!(!said.contains("cut short"), "{said}");
    for after in [&["lock"][..], &CREATE] {
        let after = describe(&succeed(after, &weave.of.workspace));
        assert!(!after.contains("cut short"), "{after}");
    }
}

/// The seat begins at the commit it was made from: rwv commits nothing in it.
#[test]
fn a_committed_file_that_each_weave_makes_for_itself_is_named_once_and_stays() {
    let weave = Weave::new();
    let project = weave.store(PROJECT);
    weave.with_a_package();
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
