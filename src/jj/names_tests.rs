//! Names git tells apart and a disk may not. Each test asks the disk its
//! fixture stands on, so that it holds on one that folds case and on one that
//! does not.

use super::engine::Session;
use super::JjVcs;
use crate::git::git_command_in_test;
use crate::vcs::{BringTo, Brought, CommitId, EditKind, MoveWarrant, Vcs as _, VcsError};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;

fn git_fed(dir: &Path, args: &[&str], input: &[u8]) -> String {
    let mut run = git_command_in_test()
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_DATE", "@1700000000 +0000")
        .env("GIT_COMMITTER_DATE", "@1700000000 +0000")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    run.stdin.take().unwrap().write_all(input).unwrap();
    let out = run.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

fn git(dir: &Path, args: &[&str]) -> String {
    git_fed(dir, args, b"")
}

/// `text` is a file, `x:text` an executable one, `->target` a link.
type Tree<'a> = &'a [(&'a str, &'a str)];

/// `git mktree` takes the names `git add` refuses or, on such a disk, cannot
/// tell apart.
fn write_tree(dir: &Path, files: &[(String, String)]) -> String {
    let mut entries = Vec::new();
    let mut below: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for (path, text) in files {
        if let Some((above, rest)) = path.split_once('/') {
            let inside = below.entry(above.to_owned()).or_default();
            inside.push((rest.to_owned(), text.clone()));
            continue;
        }
        let (mode, text) = match (text.strip_prefix("x:"), text.strip_prefix("->")) {
            (Some(text), _) => ("100755", text),
            (_, Some(target)) => ("120000", target),
            _ => ("100644", text.as_str()),
        };
        let blob = git_fed(dir, &["hash-object", "-w", "--stdin"], text.as_bytes());
        entries.push(format!("{mode} blob {blob}\t{path}\0"));
    }
    for (above, files) in below {
        entries.push(format!(
            "040000 tree {}\t{above}\0",
            write_tree(dir, &files)
        ));
    }
    git_fed(dir, &["mktree", "-z"], entries.concat().as_bytes())
}

/// A checkout standing on the first of a line of commits, one a tree.
struct Repo {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
    commits: Vec<CommitId>,
}

impl Repo {
    fn new(trees: &[Tree]) -> Self {
        Self::configured(&[], trees)
    }

    fn configured(config: &[(&str, &str)], trees: &[Tree]) -> Self {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path().join("repo");
        std::fs::create_dir(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        for (key, value) in config {
            git(&dir, &["config", key, value]);
        }
        let mut commits: Vec<CommitId> = Vec::new();
        for (n, tree) in trees.iter().enumerate() {
            let files: Vec<_> = tree
                .iter()
                .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
                .collect();
            let tree = write_tree(&dir, &files);
            let message = n.to_string();
            let mut args = vec!["commit-tree", &tree, "-m", &message];
            if let Some(last) = commits.last() {
                args.extend(["-p", last.as_str()]);
            }
            let made = git(&dir, &args);
            commits.push(CommitId::parse(&made).unwrap());
        }
        git(&dir, &["checkout", "-q", "-B", "main", commits[0].as_str()]);
        Self {
            _tmp: tmp,
            dir,
            commits,
        }
    }

    fn advance(&self, n: usize) -> Result<Brought, VcsError> {
        let checkout = JjVcs.open(&self.dir)?;
        let to = BringTo::Advance {
            to: self.commits[n].clone(),
            warrant: MoveWarrant::FastForward,
        };
        let plan = checkout.plan_bring(&checkout.view()?, to)?;
        checkout.bring(plan, None)
    }

    /// Every file of the checkout as the disk spells it, with what it holds.
    fn disk(&self) -> Vec<(String, String)> {
        fn walk(dir: &Path, above: &str, found: &mut Vec<(String, String)>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let name = entry.file_name().into_string().unwrap();
                if above.is_empty() && (name == ".git" || name == ".jj") {
                    continue;
                }
                let path = format!("{above}{name}");
                let kind = entry.file_type().unwrap();
                if kind.is_dir() {
                    walk(&entry.path(), &format!("{path}/"), found);
                } else if kind.is_symlink() {
                    let target = std::fs::read_link(entry.path()).unwrap();
                    found.push((path, format!("->{}", target.display())));
                } else {
                    found.push((path, std::fs::read_to_string(entry.path()).unwrap()));
                }
            }
        }
        let mut found = Vec::new();
        walk(&self.dir, "", &mut found);
        found.sort();
        found
    }

    fn holds(&self, files: Tree) {
        let mut wanted: Vec<_> = files
            .iter()
            .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
            .collect();
        wanted.sort();
        assert_eq!(self.disk(), wanted);
    }

    fn status(&self) -> String {
        git(&self.dir, &["status", "--porcelain", "-uall"])
    }

    fn stands_on(&self, n: usize) {
        assert_eq!(
            git(&self.dir, &["rev-parse", "HEAD"]),
            self.commits[n].as_str()
        );
    }

    /// The paths rwv calls edited, untracked ones apart.
    fn edited(&self) -> Vec<String> {
        let view = JjVcs.open(&self.dir).unwrap().view().unwrap();
        view.edits
            .into_iter()
            .filter(|edit| edit.kind != EditKind::Untracked)
            .map(|edit| edit.path)
            .collect()
    }

    /// jj's commit of the files, read anew, holds what HEAD's does.
    fn jj_is_clean(&self) {
        let session = Session::open(&self.dir).unwrap();
        let head = CommitId::parse(&git(&self.dir, &["rev-parse", "HEAD"])).unwrap();
        assert_eq!(
            session.wc().unwrap().tree().tree_ids(),
            session.commit(&head).unwrap().tree().tree_ids(),
            "jj reads an edit"
        );
    }

    fn is_clean(&self, n: usize) {
        self.stands_on(n);
        assert_eq!(self.status(), "");
        assert_eq!(self.edited(), Vec::<String>::new());
        self.jj_is_clean();
    }
}

#[test]
fn without_file_modes_a_bit_on_disk_is_no_edit_and_a_commits_bit_is_written() {
    use std::os::unix::fs::PermissionsExt as _;
    let repo = Repo::configured(
        &[("core.fileMode", "false")],
        &[
            &[("plain", "p"), ("run", "x:1")],
            &[("new", "x:n"), ("plain", "p2"), ("run", "x:2")],
            &[("new", "x:n"), ("run", "x:2")],
        ],
    );
    let chmod = |path: &str, bits| {
        let mode = std::fs::Permissions::from_mode(bits);
        std::fs::set_permissions(repo.dir.join(path), mode).unwrap();
    };
    let runs = |path: &str| {
        let meta = std::fs::metadata(repo.dir.join(path)).unwrap();
        meta.permissions().mode() & 0o100 != 0
    };
    chmod("plain", 0o755);
    chmod("run", 0o644);
    repo.is_clean(0);
    repo.advance(1).unwrap();
    repo.is_clean(1);
    assert!(runs("new") && runs("run") && !runs("plain"));
    chmod("plain", 0o755);
    repo.advance(2).unwrap();
    repo.holds(&[("new", "n"), ("run", "2")]);
    repo.is_clean(2);
}

#[test]
fn a_commit_holding_a_name_of_gits_or_jjs_own_is_refused_before_anything_moves() {
    let jjs = [".jj/x", ".jJ/x", "sub/.JJ/x", ".j\u{200c}j/x", ".jj"];
    let gits = [".GIT/x", "sub/.Git/x", ".g\u{200c}it/x", "GIT~1/x"];
    for name in jjs.into_iter().chain(gits) {
        let repo = Repo::new(&[&[("a", "1")], &[("a", "2"), (name, "planted")]]);
        repo.jj_is_clean();
        let refused = repo.advance(1).map(|_| ()).unwrap_err();
        let said = format!("{refused:#}");
        assert!(said.contains(repo.commits[1].as_str()), "{name}: {said}");
        let git_takes_it = said.contains("the git engine handles it");
        assert_eq!(git_takes_it, jjs.contains(&name), "{name}: {said}");
        repo.holds(&[("a", "1")]);
        repo.is_clean(0);
    }
}

#[test]
fn a_repository_that_tracks_a_name_of_jjs_own_is_refused_at_open() {
    for name in [".jj/x", "sub/.JJ/x"] {
        let repo = Repo::new(&[&[("a", "1")]]);
        let blob = git(&repo.dir, &["rev-parse", "HEAD:a"]);
        let entry = format!("100644,{blob},{name}");
        git(&repo.dir, &["update-index", "--add", "--cacheinfo", &entry]);
        let refused = JjVcs.open(&repo.dir).map(|_| ()).unwrap_err();
        assert!(format!("{refused:#}").contains(name), "{refused:#}");
        assert!(!repo.dir.join(".jj").exists());
    }
}
