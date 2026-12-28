//! What the tests of the readers do to a disk, and see of it.

use super::change::{BranchAt, CheckoutAt, RefAt, RootAt, StoreAt, Thing};
use super::facts::{CheckoutState, OnlyHere, PathTexts, Texts};
use super::readers::{checkout_state, texts, Belongs, Holders};
use crate::git::{git_command_in_test, git_vcs};
use crate::vcs::{CommitId, RawRefName, VcsError};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(super) fn try_git(dir: &Path, args: &[&str]) -> std::process::Output {
    git_command_in_test()
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

pub(super) fn git(dir: &Path, args: &[&str]) -> String {
    let out = try_git(dir, args);
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

pub(super) fn write(dir: &Path, path: &str, text: &str) {
    let at = dir.join(path);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, text).unwrap();
}

pub(super) fn commit(dir: &Path, path: &str, text: &str) -> CommitId {
    write(dir, path, text);
    git(dir, &["add", "-f", path]);
    git(dir, &["commit", "-q", "-m", text]);
    CommitId::parse(&git(dir, &["rev-parse", "HEAD"])).unwrap()
}

/// Every file and folder below `root` with its bytes, its mode and when it
/// was last written.
pub(super) fn everything_below(root: &Path) -> BTreeMap<PathBuf, String> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let meta = path.symlink_metadata().unwrap();
            let content = match () {
                _ if meta.is_symlink() => format!("{:?}", std::fs::read_link(&path).unwrap()),
                _ if meta.is_dir() => String::new(),
                _ => format!("{:?}", std::fs::read(&path).unwrap()),
            };
            if meta.is_dir() {
                folders.push(path.clone());
            }
            let (mode, written) = (meta.permissions(), meta.modified().unwrap());
            found.insert(path, format!("{content} {mode:?} {written:?}"));
        }
    }
    found
}

/// A folder or file nobody may open while this stands.
#[cfg(unix)]
pub(super) struct Closed(PathBuf, std::fs::Permissions);

#[cfg(unix)]
impl Closed {
    pub(super) fn new(path: PathBuf) -> Self {
        Self::to(path, 0o000)
    }

    /// As the permissions `mode` leave it.
    pub(super) fn to(path: PathBuf, mode: u32) -> Self {
        use std::os::unix::fs::PermissionsExt;
        assert!(!nix::unistd::geteuid().is_root(), "root opens every folder");
        let before = path.metadata().unwrap().permissions();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        Self(path, before)
    }
}

#[cfg(unix)]
impl Drop for Closed {
    fn drop(&mut self) {
        std::fs::set_permissions(&self.0, self.1.clone()).unwrap();
    }
}

/// A clone on `main`, and a checkout linked to it on `feat`.
pub(super) struct Weave {
    pub(super) root: tempfile::TempDir,
}

impl Weave {
    pub(super) fn new() -> Self {
        let root = crate::tempdir().unwrap();
        let weave = Self { root };
        let clone = weave.clone_dir();
        std::fs::create_dir(&clone).unwrap();
        git(&clone, &["init", "-q", "--initial-branch=main"]);
        commit(&clone, "a", "a\n");
        commit(&clone, "b", "b\n");
        let feat = weave.feat();
        let args = ["worktree", "add", "-q", "-b", "feat"];
        git(&clone, &[&args[..], &[feat.to_str().unwrap()]].concat());
        weave
    }

    pub(super) fn clone_dir(&self) -> PathBuf {
        self.root.path().join("clone")
    }

    pub(super) fn feat(&self) -> PathBuf {
        self.root.path().join("feat")
    }

    pub(super) fn at_root(&self) -> RootAt {
        RootAt(self.root.path().to_path_buf())
    }

    pub(super) fn store(&self) -> StoreAt {
        StoreAt(self.clone_dir().join(".git"))
    }

    /// Git's own folder for the linked checkout.
    pub(super) fn record(&self) -> PathBuf {
        self.store().0.join("worktrees").join("feat")
    }

    pub(super) fn linked(&self) -> Result<CheckoutState, VcsError> {
        let belongs = Belongs::LinkedTo(self.store());
        checkout_state(
            git_vcs().as_ref(),
            &CheckoutAt(self.feat()),
            &self.at_root(),
            &belongs,
        )
    }

    pub(super) fn texts(&self) -> Result<Texts, VcsError> {
        texts_in(&self.feat())
    }

    pub(super) fn differing(&self) -> BTreeMap<String, PathTexts> {
        let texts = self.texts().unwrap();
        let all = texts.all().unwrap().iter();
        all.map(|(path, texts)| (path.to_string(), texts.clone()))
            .collect()
    }

    pub(super) fn only_here(&self, this: &Thing) -> Result<OnlyHere, VcsError> {
        self.only_here_beside(this, &[])
    }

    pub(super) fn only_here_beside(
        &self,
        this: &Thing,
        beside: &[Thing],
    ) -> Result<OnlyHere, VcsError> {
        let beside = beside.iter().cloned().collect();
        Holders::read(git_vcs().as_ref(), &self.store())?.only_here(this, &beside)
    }

    /// Everything but what a removal of the checkout's folder leaves.
    pub(super) fn detached(&self, text: &str) -> CommitId {
        git(&self.feat(), &["switch", "-q", "--detach"]);
        commit(&self.feat(), "c", text)
    }

    pub(super) fn checkout(&self) -> Thing {
        Thing::Checkout(CheckoutAt(self.feat()))
    }

    pub(super) fn branch(&self, name: &str) -> RefAt {
        RefAt::Branch(BranchAt {
            store: self.store(),
            branch: RawRefName::new(name),
        })
    }
}

pub(super) fn texts_in(dir: &Path) -> Result<Texts, VcsError> {
    let tools = BTreeSet::from(["target".to_owned()]);
    texts(
        git_vcs().as_ref(),
        &CheckoutAt(dir.to_path_buf()),
        None,
        &tools,
        None,
    )
}

pub(super) fn commits(only_here: OnlyHere) -> Vec<CommitId> {
    let mut commits: Vec<CommitId> = only_here.tips.into_iter().map(|(_, c)| c).collect();
    commits.sort();
    commits.dedup();
    commits
}
