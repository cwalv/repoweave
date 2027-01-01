//! A clone that a command brings to a folder of its own before it stands in its place:
//! its `post-checkout` hook, and what of that folder is left.

use crate::common;
use crate::common::cli;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(unix)]
const LIB: &str = "local/acme/lib";

/// A weave in which a command is about to bring clones.
#[cfg(unix)]
struct Ready {
    tmp: tempfile::TempDir,
    ws: PathBuf,
    args: Vec<String>,
    /// Where they are to stand, in the order they come.
    places: Vec<&'static str>,
}

#[cfg(unix)]
impl Ready {
    /// The project `demo` with the member `LIB`, published, and an empty folder.
    fn published(has_submodule: bool) -> (tempfile::TempDir, PathBuf, [String; 2]) {
        let tmp = common::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let config = "[user]\nname = a\nemail = a@b.test\n[init]\ndefaultBranch = main\n\
                      [protocol \"file\"]\nallow = always\n";
        std::fs::write(home.join(".gitconfig"), config).unwrap();
        let lib = super::member_place_test::origin(tmp.path(), "acme/lib");
        if has_submodule {
            let sub = super::member_place_test::origin(tmp.path(), "acme/sub");
            let fills = tmp.path().join("fills");
            let git = |dir: &Path, args: &[&str]| {
                common::git_in_configured(dir, &[("protocol.file.allow", "always")], args)
            };
            git(tmp.path(), &["clone", "-q", &lib, fills.to_str().unwrap()]);
            git(&fills, &["submodule", "--quiet", "add", &sub, "sub"]);
            git(&fills, &["commit", "-qm", "sub"]);
            git(&fills, &["push", "-q", "origin", "HEAD"]);
        }
        let made = tmp.path().join("made");
        std::fs::create_dir_all(&made).unwrap();
        succeeds(tmp.path(), &made, &["init", "demo", "--history", "linear"]);
        succeeds(tmp.path(), &made, &["member", "add", &lib]);
        let (of, to) = ("made/projects/demo", "origins/acme/demo.git");
        common::git_in(tmp.path(), &["clone", "-q", "--bare", of, to]);
        let demo = common::file_url(common::under(tmp.path(), to));
        let ws = tmp.path().join("a weave");
        std::fs::create_dir(&ws).unwrap();
        (tmp, ws, [demo, lib])
    }

    fn clone(has_submodule: bool) -> Self {
        let (tmp, ws, [demo, _]) = Self::published(has_submodule);
        Self {
            tmp,
            ws,
            args: vec!["clone".to_owned(), demo],
            places: vec!["projects/demo", LIB],
        }
    }

    fn update(has_submodule: bool) -> Self {
        let Self { tmp, ws, args, .. } = Self::clone(has_submodule);
        succeeds(tmp.path(), &ws, &["clone", &args[1]]);
        std::fs::remove_dir_all(common::under(&ws, LIB)).unwrap();
        Self {
            tmp,
            ws,
            args: vec!["update".to_owned()],
            places: vec![LIB],
        }
    }

    fn member_add(has_submodule: bool) -> Self {
        let (tmp, ws, [_, lib]) = Self::published(has_submodule);
        succeeds(tmp.path(), &ws, &["init", "demo", "--history", "linear"]);
        Self {
            tmp,
            ws,
            args: ["member", "add", &lib].map(str::to_owned).to_vec(),
            places: vec![LIB],
        }
    }

    fn command(&self) -> Command {
        let args: Vec<&str> = self.args.iter().map(String::as_str).collect();
        rwv(self.tmp.path(), &self.ws, &args)
    }
}

fn rwv(tmp: &Path, dir: &Path, args: &[&str]) -> Command {
    let home = tmp.join("home");
    let mut cmd = common::rwv_std();
    cmd.args(args).current_dir(dir);
    if home.is_dir() {
        cmd.env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join("xdg"));
    }
    cmd
}

#[cfg(unix)]
fn succeeds(tmp: &Path, dir: &Path, args: &[&str]) -> String {
    let out = rwv(tmp, dir, args).output().unwrap();
    assert!(out.status.success(), "{args:?}: {}", cli::describe(&out));
    cli::describe(&out)
}

/// How a person has a hook of theirs run for every repository.
#[cfg(unix)]
#[derive(Clone, Copy)]
enum Set {
    HooksPath,
    /// Git copies it into each new repository.
    Template,
}

/// A `post-checkout` hook for every repository, which notes where it runs and with what.
#[cfg(unix)]
struct Hook {
    template: PathBuf,
    ran: PathBuf,
    set: Set,
}

#[cfg(unix)]
impl Hook {
    fn that(tmp: &Path, set: Set, then: &str) -> Self {
        let (template, ran) = (tmp.join("template"), tmp.join("ran"));
        std::fs::create_dir_all(template.join("hooks")).unwrap();
        let note = format!("echo \"$(pwd -P)|$*\" >> '{}'", ran.display());
        let hook = template.join("hooks/post-checkout");
        common::write_executable(&hook, format!("#!/bin/sh\n{note}\n{then}\n"));
        Self { template, ran, set }
    }

    fn settings(&self) -> Vec<(String, String)> {
        let (key, at) = match self.set {
            Set::HooksPath => ("core.hooksPath", self.template.join("hooks")),
            Set::Template => ("init.templateDir", self.template.clone()),
        };
        common::git_config_env(&[(key, at.to_str().unwrap())])
    }

    /// Where it ran below `root` and its arguments, since the last time this was asked.
    fn ran(&self, root: &Path) -> Vec<(String, String)> {
        let ran = std::fs::read_to_string(&self.ran).unwrap_or_default();
        let _ = std::fs::remove_file(&self.ran);
        let root = repoweave::path_spelling::resolve(root).unwrap();
        let lines = ran.lines().map(|line| line.split_once('|').unwrap());
        let below = |at: &str| match Path::new(at).strip_prefix(&root) {
            Ok(below) => below.display().to_string(),
            Err(_) => at.to_owned(),
        };
        lines
            .map(|(at, args)| (below(at), args.to_owned()))
            .collect()
    }

    /// What `git clone` of the clone at `place` gives it.
    fn args_by_git(&self, tmp: &Path, place: &Path) -> String {
        let to = tmp.join("by git");
        let (from, to_arg) = (place.to_str().unwrap(), to.to_str().unwrap());
        let mut cmd = common::git();
        cmd.args(["clone", "-q", from, to_arg]).current_dir(tmp);
        cmd.envs(self.settings()).output().unwrap();
        std::fs::remove_dir_all(&to).unwrap();
        let [(_, args)] = <[_; 1]>::try_from(self.ran(tmp)).unwrap();
        args
    }
}

/// It runs once for each clone, in its place, as at the end of `git clone`; where it says
/// no, that is named with the line that runs it again, and all else is done.
#[cfg(unix)]
fn runs_its_hook_in_its_place(ready: impl Fn() -> Ready) {
    let bring = |set: Set, then: &str| {
        let ready = ready();
        let hook = Hook::that(ready.tmp.path(), set, then);
        let out = ready.command().envs(hook.settings()).output().unwrap();
        let ran = hook.ran(&ready.ws);
        let expected = ready.places.iter().map(|place| {
            let at = common::under(&ready.ws, place);
            (place.to_string(), hook.args_by_git(ready.tmp.path(), &at))
        });
        assert_eq!(ran, expected.collect::<Vec<_>>(), "{}", cli::describe(&out));
        (ready, hook, out, ran)
    };

    for set in [Set::HooksPath, Set::Template] {
        let (_, _, out, _) = bring(set, "exit 0");
        assert!(out.status.success(), "{}", cli::describe(&out));
    }

    let (ready, hook, out, ran) = bring(Set::HooksPath, "exit 7");
    assert_eq!(out.status.code(), Some(3), "{}", cli::describe(&out));
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    for place in &ready.places {
        let at = common::under(&ready.ws, place);
        let named = format!("run the post-checkout hook in {}: ", at.display());
        assert!(said.contains(&named), "{said}");
        assert_eq!(common::git_in(&at, &["status", "--porcelain"]), "");
    }
    Hook::that(ready.tmp.path(), Set::HooksPath, "exit 0");
    let lines = said.lines().filter(|line| line.starts_with("    git -C "));
    for line in lines {
        let mut sh = common::cleared_env::command("sh");
        let typed = sh.args(["-c", line]).envs(hook.settings()).status();
        assert!(typed.unwrap().success(), "{line}");
    }
    assert_eq!(hook.ran(&ready.ws), ran);
    let after = succeeds(ready.tmp.path(), &ready.ws, &["update"]);
    assert!(!after.contains("post-checkout"), "{after}");
    assert_eq!(hook.ran(&ready.ws), []);
}

#[cfg(unix)]
#[test]
fn a_project_that_is_cloned_and_its_member_run_their_hook_in_their_places() {
    runs_its_hook_in_its_place(|| Ready::clone(false));
}

#[cfg(unix)]
#[test]
fn a_member_that_is_added_runs_its_hook_in_its_place() {
    runs_its_hook_in_its_place(|| Ready::member_add(false));
}

#[cfg(unix)]
#[test]
fn a_member_that_an_update_clones_runs_its_hook_in_its_place() {
    runs_its_hook_in_its_place(|| Ready::update(false));
}

/// Every `.rwv-brought-` folder in the weave, each with whether a file has come into it.
fn brought_folders(ws: &Path) -> Vec<(PathBuf, bool)> {
    fn holds_a_file(dir: &Path) -> bool {
        // What hides the folder from git is there from the first.
        let entries = std::fs::read_dir(dir).unwrap().map(|it| it.unwrap());
        let mut came = entries.filter(|it| it.file_name() != ".gitignore");
        came.any(|it| !it.file_type().unwrap().is_dir() || holds_a_file(&it.path()))
    }
    let mut found = Vec::new();
    let mut folders = vec![ws.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().map(|it| it.unwrap()) {
            let (name, at) = (entry.file_name(), entry.path());
            if name.to_str().unwrap().starts_with(".rwv-brought-") {
                found.push((at.clone(), holds_a_file(&at)));
            } else if entry.file_type().unwrap().is_dir() && name != ".git" {
                folders.push(at);
            }
        }
    }
    found.sort();
    found
}

/// The lines that doctor has of folders that a run which was cut short left.
fn named_by_doctor(tmp: &Path, ws: &Path, more: &[&str]) -> Vec<String> {
    let args = [&["doctor"], more].concat();
    let out = rwv(tmp, ws, &args).output().unwrap();
    let said = cli::describe(&out);
    let named = said
        .lines()
        .filter(|line| line.contains("interrupted-clone"));
    named.map(str::to_owned).collect()
}

/// A folder that holds a file is named by doctor until its person types the line that
/// removes it; the next command that clones takes one that holds none away.
#[cfg(unix)]
fn is_named_or_goes(ready: &Ready, moment: &str, then: &[&str], holds_a_file: bool) {
    let left = brought_folders(&ready.ws);
    let [(folder, holds)] = &left[..] else {
        panic!("{moment}: {left:?}");
    };
    assert_eq!(*holds, holds_a_file, "{moment}");
    let doctor = |more: &[&str]| named_by_doctor(ready.tmp.path(), &ready.ws, more);
    let named = doctor(&[]);
    assert_eq!(named.len(), usize::from(*holds), "{moment}: {named:?}");

    succeeds(ready.tmp.path(), &ready.ws, then);

    let stays = if *holds { left.clone() } else { Vec::new() };
    assert_eq!(brought_folders(&ready.ws), stays, "{moment}");
    if let [line] = &named[..] {
        assert!(line.contains(folder.to_str().unwrap()), "{line}");
        assert_eq!(doctor(&["--fix"]), named, "{moment}");
        assert_eq!(brought_folders(&ready.ws), stays, "{moment}");
        let (_, removes) = line.split_once("To remove it: ").unwrap();
        let typed = common::cleared_env::command("sh")
            .args(["-c", removes])
            .status();
        assert!(typed.unwrap().success(), "{removes}");
        assert_eq!(brought_folders(&ready.ws), []);
        assert_eq!(doctor(&[]), [""; 0]);
    }
}

/// Git's side of a clone that waits as it is to send the objects of one repository.
#[cfg(unix)]
struct Waits {
    began: PathBuf,
    goes_on: PathBuf,
}

#[cfg(unix)]
impl Waits {
    fn to_send(ready: &Ready, repository: &str) -> Self {
        let tmp = ready.tmp.path();
        let [began, goes_on, hook] = ["began", "goes on", "sends"].map(|name| tmp.join(name));
        let waits = format!(
            "#!/bin/sh\ncase \"$PWD\" in */{repository}.git)\n  : > '{}'\n  while [ ! -e '{}' ] && [ \
             -d '{}' ]; do sleep 0.02; done;;\nesac\nexec \"$@\"\n",
            began.display(),
            goes_on.display(),
            tmp.display()
        );
        common::write_executable(&hook, waits);
        let config = tmp.join("home/.gitconfig");
        let mut text = std::fs::read_to_string(&config).unwrap();
        text += &format!("[uploadpack]\npackObjectsHook = \"{}\"\n", hook.display());
        std::fs::write(config, text).unwrap();
        Self { began, goes_on }
    }

    fn until_it_began(&self, child: &mut std::process::Child) {
        while !self.began.exists() {
            assert_eq!(child.try_wait().unwrap(), None, "it ended before");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

/// Git goes on for a moment where rwv is killed or interrupted.
#[cfg(unix)]
fn until_all_of_it_ended(job: &std::process::Child) {
    let group = nix::unistd::Pid::from_raw(i32::try_from(job.id()).unwrap());
    while nix::sys::signal::killpg(group, None).is_ok() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// The one that still runs isn't named, whatever is in its folder by then.
#[cfg(unix)]
#[test]
fn what_an_interrupted_or_killed_clone_left_is_named_or_goes() {
    use common::job::{as_foreground_job, interrupt_foreground_job};
    let clone: fn(bool) -> Ready = Ready::clone;
    let cases = [
        // Git clears what it had written where it's interrupted too.
        (clone, "demo", false, false),
        (clone, "demo", true, true),
        (Ready::update, "lib", false, false),
        (Ready::member_add, "lib", true, true),
        (Ready::member_add, "sub", false, true),
    ];
    let case =
        |(ready, repository, is_killed, holds_a_file): (fn(bool) -> Ready, &str, bool, bool)| {
            let ready = ready(true);
            let moment = format!("{:?}, {repository}, {is_killed}", ready.args);
            let waits = Waits::to_send(&ready, repository);
            let mut cmd = ready.command();
            let mut run = as_foreground_job(&mut cmd).spawn().unwrap();
            waits.until_it_began(&mut run);
            assert!(brought_folders(&ready.ws)[0].1, "{moment}");
            assert_eq!(
                named_by_doctor(ready.tmp.path(), &ready.ws, &[]),
                [""; 0],
                "{moment}"
            );
            match is_killed {
                true => run.kill().unwrap(),
                false => interrupt_foreground_job(&run),
            }
            run.wait().unwrap();
            std::fs::write(&waits.goes_on, "").unwrap();
            until_all_of_it_ended(&run);
            let again: Vec<&str> = ready.args.iter().map(String::as_str).collect();
            is_named_or_goes(&ready, &moment, &again, holds_a_file);
        };
    std::thread::scope(|all| {
        for of in cases {
            all.spawn(move || case(of));
        }
    });
}

/// Another command that clones beside it leaves it, also before git has written a file.
#[cfg(unix)]
#[test]
fn the_folder_of_a_clone_that_still_comes_stays() {
    let ready = Ready::member_add(false);
    let tmp = ready.tmp.path();
    let [began, goes_on] = ["began", "goes on"].map(|name| tmp.join(name));
    let path = super::member_add_test::stands_in_for(
        &tmp.join("bin"),
        "git",
        &format!(
            "case \" $* \" in *\" clone \"*)\n  : > '{}'\n  while [ ! -e '{}' ] && [ -d '{}' ]; do \
             sleep 0.02; done;;\nesac",
            began.display(),
            goes_on.display(),
            tmp.display()
        ),
    );
    let mut run = ready.command().env("PATH", path).spawn().unwrap();
    Waits {
        began,
        goes_on: goes_on.clone(),
    }
    .until_it_began(&mut run);
    let waits = brought_folders(&ready.ws);
    assert!(matches!(&waits[..], [(_, false)]), "{waits:?}");

    let other = super::member_place_test::origin(tmp, "acme/other");
    succeeds(tmp, &ready.ws, &["member", "add", &other]);

    assert_eq!(brought_folders(&ready.ws), waits);
    std::fs::write(goes_on, "").unwrap();
    assert!(run.wait().unwrap().success());
    assert_eq!(brought_folders(&ready.ws), []);
}

/// Made and not yet in its place, what an init has is named too.
#[cfg(all(unix, feature = "test-pause"))]
#[test]
fn what_a_killed_init_left_is_named() {
    let (tmp, ws, _) = Ready::published(false);
    let args = ["init", "new", "--history", "linear"].map(str::to_owned);
    let places = Vec::new();
    let args = args.to_vec();
    let ready = Ready {
        tmp,
        ws,
        args,
        places,
    };
    let pause = ready.tmp.path().join("pause");
    let held = common::pause::Paused::spawn(ready.command(), "records-write", &pause);
    held.unwrap_or_else(|e| panic!("{e}")).kill();
    let again: Vec<&str> = ready.args.iter().map(String::as_str).collect();
    is_named_or_goes(&ready, "init", &again, true);
}

/// Whether `next` takes nothing that doctor named before it, and whether a folder with
/// something in it was there and had no name.
#[cfg(feature = "test-pause")]
pub(super) fn is_unnamed_where_a_clone_still_goes(ws: &Path, next: impl FnOnce()) -> bool {
    let held = brought_folders(ws).into_iter().filter(|(_, holds)| *holds);
    let held: Vec<_> = held.collect();
    let named = named_by_doctor(ws.parent().unwrap(), ws, &[]);
    next();
    let is_named = !named.is_empty();
    if is_named {
        assert_eq!(brought_folders(ws), held, "{named:?}");
    }
    !is_named && !held.is_empty()
}

/// Where a member lies in another one, which ignores it, the folder that it's brought to
/// is no edit of that one's.
#[cfg(unix)]
#[test]
fn a_member_that_comes_inside_another_is_no_edit_there() {
    let ready = Ready::clone(false);
    let (tmp, ws) = (ready.tmp.path(), &ready.ws);
    succeeds(tmp, ws, &["clone", &ready.args[1]]);
    let lib = common::under(ws, LIB);
    std::fs::write(lib.join(".gitignore"), "/inner/\n").unwrap();
    common::git_in(&lib, &["add", "-A"]);
    common::git_in(&lib, &["commit", "-qm", "ignores it"]);
    let inner = super::member_place_test::origin(tmp, "acme/inner");
    let file = ws.join("projects/demo/rwv.toml");
    let mut text = std::fs::read_to_string(&file).unwrap();
    text += &format!(
        "\n[repositories.\"{LIB}/inner\"]\ntype = \"git\"\nurl = \"{inner}\"\nbranch = \"main\"\n\
         role = \"owned\"\n"
    );
    std::fs::write(&file, text).unwrap();
    let status = || succeeds(tmp, ws, &["status"]);
    let before = status();
    let waits = Waits::to_send(&ready, "inner");
    let mut cmd = rwv(tmp, ws, &["update"]);
    let mut run = common::job::as_foreground_job(&mut cmd).spawn().unwrap();
    waits.until_it_began(&mut run);
    let comes = status();
    run.kill().unwrap();
    run.wait().unwrap();
    std::fs::write(&waits.goes_on, "").unwrap();
    until_all_of_it_ended(&run);

    assert!(matches!(&brought_folders(&lib)[..], [(_, true)]));
    assert_eq!([comes, status()], [before.clone(), before]);
    assert_eq!(common::git_in(&lib, &["status", "--porcelain"]), "");
    succeeds(tmp, ws, &["update"]);
    assert!(lib.join("inner/.git").is_dir());
}

/// Git runs none where it makes a repository.
#[cfg(unix)]
#[test]
fn a_project_that_is_made_new_runs_no_post_checkout() {
    let tmp = common::tempdir().unwrap();
    let (ws, home) = (tmp.path().join("ws"), tmp.path().join("home"));
    std::fs::create_dir(&ws).unwrap();
    std::fs::create_dir(&home).unwrap();
    let hook = Hook::that(tmp.path(), Set::HooksPath, "exit 7");
    let hooks = hook.template.join("hooks");
    let hooks = hooks.display();
    let config = format!("[user]\nname = a\nemail = a@b.test\n[core]\nhooksPath = {hooks}\n");
    std::fs::write(home.join(".gitconfig"), config).unwrap();
    let mut cmd = common::rwv_std();
    cmd.args(["init", "demo", "--history", "linear"]);
    cmd.current_dir(&ws).env("HOME", &home);
    let out = cmd.env("XDG_CONFIG_HOME", home.join("xdg")).output();
    let out = out.unwrap();
    assert!(out.status.success(), "{}", cli::describe(&out));
    assert_eq!(hook.ran(&ws), []);
}
