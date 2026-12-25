use super::*;
use crate::git::git_command_in_test;

fn git(dir: &Path, args: &[&str]) {
    let out = git_command_in_test()
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
}

fn words(command: &Command) -> Vec<String> {
    std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(|word| word.to_string_lossy().into_owned())
        .collect()
}

/// `text` as a hook file whose path holds what a shell would read as its own.
fn hook_in(dir: &Path, name: &str, text: &str) -> PathBuf {
    let hook = dir.join("it's {a,b} [c] $HOME").join("hooks").join(name);
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    crate::write_executable(&hook, text);
    hook
}

#[test]
fn a_hook_is_started_by_its_path_everywhere_but_on_windows() {
    let dir = crate::tempdir().unwrap();
    for text in ["#!/bin/sh\n", "exit 0\n"] {
        let hook = hook_in(dir.path(), "pre-commit", text);
        let (command, way_out) = start(&hook, &[Path::new(r"a\b")], false);
        assert_eq!(
            words(&command),
            [crate::spelled::native(&hook).as_str(), r"a\b"]
        );
        assert_eq!(way_out, None);
    }
}

#[test]
fn gits_shell_starts_a_script_on_windows_by_its_path_in_one_word() {
    let dir = crate::tempdir().unwrap();
    let below = dir.path().join(r"a\b");
    let hook = hook_in(&below, "commit-msg", "#!/usr/bin/env python3\n");
    let args = [r"C:\w\.git\COMMIT_EDITMSG", "it's", ""].map(Path::new);
    let (command, way_out) = start(&hook, &args, true);
    let quoted = hook
        .to_str()
        .unwrap()
        .replace('\\', "/")
        .replace('\'', r"'\''");
    let shell = gix::path::env::shell_command();
    let mut wanted = words(&shell);
    wanted.push("-c".to_owned());
    wanted.push(format!(
        r"exec '{quoted}' C:/w/.git/COMMIT_EDITMSG 'it'\''s' ''"
    ));
    assert_eq!(words(&command), wanted);
    assert_eq!(way_out, Some(NO_SHELL));

    let plain = dir.path().join("post-commit");
    crate::write_executable(&plain, "#!/bin/sh\n");
    let (command, _) = start(&plain, &[], true);
    let script = words(&command).pop().unwrap();
    assert!(
        script.starts_with("exec "),
        "a word with no space goes unquoted: {script}"
    );
}

#[test]
fn a_hook_with_no_interpreter_line_is_started_itself_on_windows() {
    let dir = crate::tempdir().unwrap();
    for text in ["MZ a program", "echo no interpreter\n", "#", ""] {
        let hook = hook_in(dir.path(), "pre-commit", text);
        let (command, way_out) = start(&hook, &[Path::new(r"C:\w\a")], true);
        assert_eq!(
            words(&command),
            [crate::spelled::native(&hook).as_str(), "C:/w/a"]
        );
        assert_eq!(way_out, Some(NO_INTERPRETER), "{text}");
    }
}

#[test]
fn a_hook_named_as_a_program_is_found_on_windows_where_the_bare_name_is_no_file() {
    let dir = crate::tempdir().unwrap();
    let found = |on_windows| {
        find(dir.path(), "pre-commit", on_windows)
            .map(|hook| hook.file_name().unwrap().to_str().unwrap().to_owned())
    };
    assert_eq!([found(false), found(true)], [None, None]);
    crate::write_executable(&dir.path().join("pre-commit.exe"), "MZ");
    assert_eq!(found(false), None);
    assert_eq!(found(true).as_deref(), Some("pre-commit.exe"));
    crate::write_executable(&dir.path().join("pre-commit"), "#!/bin/sh\n");
    for on_windows in [false, true] {
        assert_eq!(found(on_windows).as_deref(), Some("pre-commit"));
    }
}

/// The ways this system can start a hook, that of Windows among them: its shell
/// is git's there and `/bin/sh` elsewhere.
const WAYS: &[bool] = if cfg!(windows) {
    &[true]
} else {
    &[false, true]
};

/// A repository whose `core.hooksPath` holds `text` as its post-commit hook.
fn repo_with(text: &str) -> (tempfile::TempDir, gix::Repository) {
    let dir = crate::tempdir().unwrap();
    gix::init(dir.path()).unwrap();
    let hook = hook_in(dir.path(), "post-commit", text);
    let hooks = hook.parent().unwrap().to_str().unwrap();
    git(dir.path(), &["config", "core.hooksPath", hooks]);
    let repo = gix::open(dir.path()).unwrap();
    (dir, repo)
}

fn hooks<'r>(repo: &'r gix::Repository, dir: &'r Path, on_windows: bool) -> Hooks<'r> {
    Hooks {
        repo,
        dir,
        on_windows,
    }
}

/// The ways this system can start a hook with no `#!` line that is no program.
const WAYS_WITHOUT_A_LINE: &[bool] = if cfg!(windows) { &[] } else { &[false] };

#[test]
fn a_hook_gets_its_arguments_input_directory_and_environment_each_way() {
    let does = "printf '%s\\n' \"$#\" \"$@\" \"$GIT_DIR\" \"$GIT_INDEX_FILE\" \"$GIT_EDITOR\"\n\
                cat - here\nexit 1\n";
    for (line, ways) in [("#!/bin/sh\n", WAYS), ("", WAYS_WITHOUT_A_LINE)] {
        let (dir, repo) = repo_with(&format!("{line}{does}"));
        std::fs::write(dir.path().join("here"), "the checkout\n").unwrap();
        for &on_windows in ways {
            let hooks = hooks(&repo, dir.path(), on_windows);
            let index = dir.path().join("an index");
            let args = ["it's {a,b}", "*", ""].map(Path::new);
            let refused = hooks.run("post-commit", &args, &index, b"input\n");
            let [git_dir, index] = [repo.git_dir(), &index]
                .map(|path| slashed(path, on_windows).into_string().unwrap());
            let wanted =
                format!("3\nit's {{a,b}}\n*\n\n{git_dir}\n{index}\n:\ninput\nthe checkout\n");
            let refused = refused.unwrap_err();
            assert_eq!(refused.hook_said(), Some(wanted.as_str()), "{on_windows}");
        }
    }
}

#[test]
fn a_hook_with_no_interpreter_line_ends_as_any_other() {
    for (text, passes) in [("exit 0\n", true), ("echo no\nexit 1\n", false)] {
        let (dir, repo) = repo_with(text);
        for &on_windows in WAYS_WITHOUT_A_LINE {
            let hooks = hooks(&repo, dir.path(), on_windows);
            let index = Path::new("index");
            let ran = hooks.run("post-commit", &[], index, &[]);
            assert_eq!(ran.is_ok(), passes, "{ran:?}");
            if let Err(refused) = ran {
                assert_eq!(refused.hook_said(), Some("no\n"));
            }
            assert_eq!(hooks.run_after("post-commit", &[], index, &[]), None);
        }
    }
}

#[test]
fn a_hook_in_another_language_is_run_by_the_interpreter_it_names_each_way() {
    let text = "#!/usr/bin/env cat\nexit 1\n";
    let (dir, repo) = repo_with(text);
    for &on_windows in WAYS {
        let hooks = hooks(&repo, dir.path(), on_windows);
        let out = hooks.end_of("post-commit", &[], Path::new("index"), &[]);
        let out = out.unwrap().expect("there is one");
        assert_eq!((said(&out).as_str(), out.status.code()), (text, Some(0)));
    }
}

#[test]
fn a_hook_after_the_deed_is_heard_of_where_it_did_not_run_each_way() {
    for (text, heard) in [
        ("#!/no/such/interpreter\n", true),
        ("#!/bin/sh\necho no\nexit 1\n", false),
        ("#!/bin/sh\n", false),
    ] {
        let (dir, repo) = repo_with(text);
        for &on_windows in WAYS {
            let hooks = hooks(&repo, dir.path(), on_windows);
            let said = hooks.run_after("post-commit", &[], Path::new("index"), &[]);
            assert_eq!(said.is_some(), heard, "{on_windows}, {text}: {said:?}");
            let Some(said) = said else { continue };
            let head = format!(
                "rwv: the post-commit hook in {} did not run, which changes nothing: ",
                crate::spelled::native(dir.path())
            );
            assert!(said.starts_with(&head), "{said}");
            let hook = Path::new("hooks").join("post-commit");
            assert!(crate::spelled::names_path(&said, &hook), "{said}");
        }
    }
}

#[test]
fn a_shell_that_does_not_start_on_windows_is_named_with_the_way_out() {
    let (dir, repo) = repo_with("#!/bin/sh\n");
    let gone = dir.path().join("gone");
    let ran = |on_windows| {
        let hooks = hooks(&repo, &gone, on_windows);
        hooks.run("post-commit", &[], Path::new("index"), &[])
    };
    let said = ran(true).unwrap_err().to_string();
    let shell = Path::new(gix::path::env::shell()).display().to_string();
    for part in [
        "run the post-commit hook ",
        &shell,
        "did not start",
        NO_SHELL,
    ] {
        assert!(crate::spelled::says(&said, part), "{part}: {said}");
    }
    assert!(!ran(false).unwrap_err().to_string().contains(NO_SHELL));
}
