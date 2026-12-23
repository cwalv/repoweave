use super::*;
use std::time::{Duration, SystemTime};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = crate::git::git_command_in_test()
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

fn date(at: &Path, when: SystemTime) {
    let file = std::fs::File::options().write(true).open(at).unwrap();
    file.set_modified(when).unwrap();
}

/// `diff-index` alone reads no file whose stat data is as its entry says, and
/// lists every file whose entry says nothing.
#[test]
fn an_index_written_after_an_edit_as_old_as_the_last_one_shows_that_edit_and_no_other_file() {
    shows_the_edit_alone(&[]);
}

#[test]
fn an_edit_shows_alone_once_a_sparse_index_is_written_whole() {
    shows_the_edit_alone(&["sparse-checkout", "set", "--cone", "--sparse-index", "in"]);
}

fn shows_the_edit_alone(left_out_by: &[&str]) {
    let tmp = crate::tempdir().unwrap();
    let dir = tmp.path();
    let moment = SystemTime::now() - Duration::from_secs(10);
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "core.trustCtime", "false"]);
    for path in ["edited", "unchanged"] {
        std::fs::write(dir.join(path), "one\n").unwrap();
        date(&dir.join(path), moment);
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink("unchanged", dir.join("link")).unwrap();
    for within in ["in", "out"] {
        std::fs::create_dir(dir.join(within)).unwrap();
        std::fs::write(dir.join(within).join("f"), "one\n").unwrap();
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "one"]);
    if !left_out_by.is_empty() {
        git(dir, left_out_by);
        assert!(!dir.join("out").exists());
    }
    date(&dir.join(".git/index"), moment);
    std::fs::write(dir.join("edited"), "two\n").unwrap();
    date(&dir.join("edited"), moment);

    let repo = crate::jj::gix_at(dir).unwrap();
    write(&repo, &mut open(&repo).unwrap()).unwrap();

    assert_eq!(git(dir, &["diff-index", "--name-only", "HEAD"]), "edited");
}
