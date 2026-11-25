use super::history::GitHistory;
use super::{git_dir_link, store_path_in, GitDirLink, GitVcs};
use crate::path_spelling::{printed_path, CanonicalPath};
use crate::vcs::{
    Checkout, CheckoutOps, CheckoutView, CommitId, History, Spelled, Store, StoreId, StoreOps,
    VcsError,
};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

#[derive(Debug)]
struct GitStore {
    id: StoreId,
    common_dir: PathBuf,
    objects: StoreId,
    /// Where git runs to answer for the store as a whole. Inside a separate
    /// git dir git names that dir as the main worktree, so a checkout of the
    /// store is preferred.
    run_in: PathBuf,
    home: OnceLock<Option<PathBuf>>,
    history: GitHistory,
}

impl StoreOps for GitStore {
    fn id(&self) -> &StoreId {
        &self.id
    }

    fn shared_dir(&self) -> &Path {
        &self.common_dir
    }

    fn home(&self) -> Result<Option<&Path>, VcsError> {
        if let Some(home) = self.home.get() {
            return Ok(home.as_deref());
        }
        let listing =
            GitVcs::run_trimmed_awaiting_peers(["worktree", "list", "--porcelain"], &self.run_in)?;
        let main = listing.split("\n\n").next().unwrap_or_default();
        let home = if main.lines().any(|line| line == "bare") {
            None
        } else {
            main.lines()
                .find_map(|line| line.strip_prefix("worktree "))
                .map(printed_path)
        };
        Ok(self.home.get_or_init(|| home).as_deref())
    }

    fn history(&self) -> &dyn History {
        &self.history
    }

    fn display_names(&self, at: &[CommitId]) -> Result<BTreeMap<CommitId, String>, VcsError> {
        if at.is_empty() {
            return Ok(BTreeMap::new());
        }
        let listing = GitVcs::run_trimmed(
            [
                "for-each-ref",
                "--format=%(objectname) %(*objectname) %(refname:strip=2)",
                "refs/tags",
            ],
            &self.run_in,
        )?;
        let mut candidates: BTreeMap<CommitId, Vec<&str>> = BTreeMap::new();
        for line in listing.lines() {
            let mut fields = line.splitn(3, ' ');
            let (Some(object), Some(peeled), Some(name)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            let Ok(commit) = CommitId::parse(if peeled.is_empty() { object } else { peeled })
            else {
                continue;
            };
            if at.contains(&commit) && !super::is_transient_tag(name) {
                candidates.entry(commit).or_default().push(name);
            }
        }
        Ok(candidates
            .into_iter()
            .map(|(commit, names)| {
                let chosen = names
                    .iter()
                    .find(|name| crate::vcs::is_release_shape_name(name))
                    .unwrap_or(&names[0]);
                (commit, (*chosen).to_owned())
            })
            .collect())
    }
}

#[derive(Debug)]
struct GitCheckout {
    dir: PathBuf,
    private_dir: PathBuf,
    link: GitDirLink,
    store: Store,
    is_home: bool,
}

impl CheckoutOps for GitCheckout {
    fn dir(&self) -> &Path {
        &self.dir
    }

    fn store(&self) -> &Store {
        &self.store
    }

    fn is_store_home(&self) -> bool {
        self.is_home
    }

    fn private_dir(&self) -> Result<&Path, VcsError> {
        if git_dir_link(&self.dir).as_ref() != Some(&self.link) {
            return Err(VcsError::Replaced {
                repo: self.dir.clone(),
            });
        }
        Ok(&self.private_dir)
    }

    fn resolve(&self, spelled: &Spelled) -> Result<Option<CommitId>, VcsError> {
        GitHistory::resolve(&self.dir, spelled)
    }

    fn view(&self) -> Result<CheckoutView, VcsError> {
        super::view::read(&super::view::Layout {
            dir: &self.dir,
            private_dir: self.private_dir()?,
            common_dir: self.store.shared_dir(),
        })
    }
}

/// One `GitStore` per store directory while any handle holds it, so every
/// checkout of a store opened in this process shares its answers.
fn registered(
    common_dir: &Path,
    run_in: &Path,
    home: Option<&Path>,
) -> Result<Arc<GitStore>, VcsError> {
    static STORES: OnceLock<Mutex<HashMap<StoreId, Weak<GitStore>>>> = OnceLock::new();
    let id = StoreId::of(common_dir)?;
    let mut stores = STORES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    stores.retain(|_, store| store.strong_count() > 0);
    let objects = StoreId::of(&common_dir.join("objects"))?;
    if let Some(store) = stores.get(&id).and_then(Weak::upgrade).filter(|store| {
        store.objects == objects && CanonicalPath::of(&store.common_dir).same_directory(common_dir)
    }) {
        if let Some(home) = home {
            let _ = store.home.set(Some(home.to_path_buf()));
        }
        return Ok(store);
    }
    let store = Arc::new(GitStore {
        id: id.clone(),
        common_dir: common_dir.to_path_buf(),
        objects,
        run_in: run_in.to_path_buf(),
        home: home.map_or_else(OnceLock::new, |home| {
            OnceLock::from(Some(home.to_path_buf()))
        }),
        history: GitHistory::new(run_in, common_dir),
    });
    stores.insert(id, Arc::downgrade(&store));
    Ok(store)
}

pub(super) fn open(dir: &Path) -> Result<Checkout, VcsError> {
    match store_path_in(dir).symlink_metadata() {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(VcsError::NotARepo(dir.to_path_buf()))
        }
        Err(source) => {
            return Err(VcsError::Io {
                ctx: format!("failed to read {}", store_path_in(dir).display()),
                source,
            })
        }
    }
    let unreadable = |detail: String| VcsError::Unreadable {
        repo: dir.to_path_buf(),
        detail,
    };
    let Some(link) = git_dir_link(dir) else {
        return Err(unreadable(format!(
            "{} names no git directory",
            store_path_in(dir).display()
        )));
    };
    let answer = GitVcs::run_trimmed(
        [
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-dir",
            "--git-common-dir",
        ],
        dir,
    )
    .map_err(|e| unreadable(format!("{e:#}")))?;
    let [top, private_dir, common_dir] = answer.lines().collect::<Vec<_>>()[..] else {
        return Err(unreadable(format!("git answered {answer:?}")));
    };
    let (top, private_dir, common_dir) = (
        printed_path(top),
        printed_path(private_dir),
        printed_path(common_dir),
    );
    if !CanonicalPath::of(dir).same_directory(&top) {
        return Err(unreadable(format!(
            "git answers for the enclosing checkout at {}",
            top.display()
        )));
    }
    let is_home = CanonicalPath::of(&private_dir) == CanonicalPath::of(&common_dir);
    let store = registered(&common_dir, dir, is_home.then_some(dir))?;
    Ok(Arc::new(GitCheckout {
        dir: dir.to_path_buf(),
        private_dir,
        link,
        store,
        is_home,
    }))
}

pub(super) fn open_store(at: &Path) -> Result<Store, VcsError> {
    let run_in = GitVcs::work_dir_for_store(at);
    let common_dir = GitVcs::run_trimmed(
        ["rev-parse", "--path-format=absolute", "--git-common-dir"],
        &run_in,
    )
    .map_err(|e| match at.exists() {
        true => VcsError::Unreadable {
            repo: at.to_path_buf(),
            detail: format!("{e:#}"),
        },
        false => VcsError::NotARepo(at.to_path_buf()),
    })?;
    Ok(registered(&printed_path(&common_dir), &run_in, None)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn clone_with_linked(root: &Path) -> (PathBuf, PathBuf) {
        let main = root.join("main");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "--initial-branch=main"]);
        git(
            &main,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "x",
            ],
        );
        let linked = root.join("linked");
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "side",
                linked.to_str().unwrap(),
            ],
        );
        (main, linked)
    }

    #[test]
    fn checkouts_of_one_store_share_one_store_handle_and_know_its_home() {
        let tmp = crate::tempdir().unwrap();
        let (main, linked) = clone_with_linked(tmp.path());
        let a = open(&main).unwrap();
        let b = open(&linked).unwrap();
        assert!(Arc::ptr_eq(a.store(), b.store()));
        assert!(a.is_store_home());
        assert!(!b.is_store_home());
        let home = b.store().home().unwrap().unwrap();
        assert!(CanonicalPath::of(home).same_directory(&main));
        let by_store = open_store(a.store().shared_dir()).unwrap();
        assert!(Arc::ptr_eq(a.store(), &by_store));
    }

    #[test]
    fn a_store_reached_through_two_spellings_is_one_store() {
        let tmp = crate::tempdir().unwrap();
        let (main, _) = clone_with_linked(tmp.path());
        let held = open(&main).unwrap();
        let other_spelling = tmp.path().join("main").join("..").join("main");
        let again = open(&other_spelling).unwrap();
        assert!(Arc::ptr_eq(held.store(), again.store()));
    }

    #[test]
    fn a_directory_inside_a_checkout_is_not_one() {
        let tmp = crate::tempdir().unwrap();
        let (main, _) = clone_with_linked(tmp.path());
        let inner = main.join("sub");
        std::fs::create_dir(&inner).unwrap();
        assert!(matches!(open(&inner), Err(VcsError::NotARepo(_))));
    }

    #[test]
    fn an_empty_git_directory_reads_as_unreadable_never_as_the_enclosing_checkout() {
        let tmp = crate::tempdir().unwrap();
        let (main, _) = clone_with_linked(tmp.path());
        let inner = main.join("sub");
        std::fs::create_dir_all(inner.join(".git")).unwrap();
        assert!(matches!(open(&inner), Err(VcsError::Unreadable { .. })));
    }

    #[test]
    fn a_linked_checkout_whose_pointer_changed_refuses_as_replaced() {
        let tmp = crate::tempdir().unwrap();
        let (main, linked) = clone_with_linked(tmp.path());
        let other = tmp.path().join("other");
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "third",
                other.to_str().unwrap(),
            ],
        );
        let held = open(&linked).unwrap();
        held.private_dir().unwrap();
        std::fs::copy(other.join(".git"), linked.join(".git")).unwrap();
        assert!(matches!(held.private_dir(), Err(VcsError::Replaced { .. })));
    }
}
