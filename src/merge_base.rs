//! The one base two commits of a project repo are judged against.

use crate::lock_merge::Held;
use crate::manifest::{LockEntry, LockFile, Manifest, RepoPath};
use crate::manifest_conflict::{at, entries, put};
use crate::vcs::{CommitId, History, Vcs};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The `rwv.toml` and lock two commits are judged against: their merge
/// base's, or, where they have several, those bases', merged by their values
/// first, as the VCS merges its bases before it merges the two. An entry the
/// bases changed differently is unsettled: no value is the base's there, so
/// a difference between the two commits in it is either side's. The
/// `rwv.toml` holds one base's value at an unsettled entry; the lock holds no
/// pin that is unsettled.
pub(crate) struct MergeBase {
    text: Option<String>,
    lock: Option<LockFile>,
    unsettled: Unsettled,
}

/// The entries of `rwv.toml`, as paths of keys, that a merge of bases leaves
/// unsettled.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Unsettled(BTreeSet<Vec<String>>);

impl Unsettled {
    /// Whether the entry at `path` holds a settled value: neither it, nor a
    /// table holding it, nor a key under it is unsettled.
    pub(crate) fn settles(&self, path: &[&str]) -> bool {
        !self.holds(path)
    }

    fn holds(&self, path: &[impl AsRef<str>]) -> bool {
        self.0.iter().any(|unsettled| {
            unsettled
                .iter()
                .zip(path)
                .all(|(unsettled, key)| unsettled == key.as_ref())
        })
    }
}

impl MergeBase {
    /// The base of `a` and `b` in the project repo at `dir`, its lock
    /// included; `None` where they share no history.
    pub(crate) fn of(
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
        a: &CommitId,
        b: &CommitId,
    ) -> anyhow::Result<Option<Self>> {
        Self::read(vcs, views, dir, (a, b), true)
    }

    /// The base of `a` and `b`, whose lock is not read: it holds none.
    pub(crate) fn of_manifest(
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
        a: &CommitId,
        b: &CommitId,
    ) -> anyhow::Result<Option<Self>> {
        Self::read(vcs, views, dir, (a, b), false)
    }

    fn read(
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
        (a, b): (&CommitId, &CommitId),
        locks: bool,
    ) -> anyhow::Result<Option<Self>> {
        let store = views.store_handle(vcs, dir)?;
        let history = store.history();
        let bases = history.merge_bases(a, b)?;
        let reader = Reader {
            vcs,
            dir,
            history,
            locks,
        };
        Ok(match bases.as_slice() {
            [] => None,
            [only] => Some(Self {
                text: crate::vcs::text_at(vcs, dir, only, Manifest::FILE_NAME),
                lock: reader
                    .lock(only)?
                    .map(|repositories| LockFile { repositories }),
                unsettled: Unsettled::default(),
            }),
            several => {
                let merged = reader.merged(several)?;
                Some(Self {
                    text: merged.table.as_ref().map(toml::to_string).transpose()?,
                    lock: merged.lock.map(|mut pins| {
                        pins.retain(|path, _| !merged.unsettled_pins.contains(path));
                        LockFile { repositories: pins }
                    }),
                    unsettled: merged.unsettled,
                })
            }
        })
    }

    /// `rwv.toml` as the base holds it; `None` where a base holds none, or
    /// one that does not read.
    pub(crate) fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }

    pub(crate) fn manifest(&self) -> Option<Manifest> {
        Manifest::reads_at_commit(self.text()?)
    }

    pub(crate) fn lock(&self) -> Option<&LockFile> {
        self.lock.as_ref()
    }

    pub(crate) fn unsettled(&self) -> &Unsettled {
        &self.unsettled
    }

    /// The pins and declared branches the base holds.
    pub(crate) fn held(&self) -> Held {
        let mut held = Held::default();
        for (path, entry) in self.lock.iter().flat_map(LockFile::iter_entries) {
            held.pins.insert(path.clone(), entry.version.clone());
        }
        for (path, entry) in self.manifest().iter().flat_map(Manifest::iter_entries) {
            held.declared.insert(
                path.clone(),
                entry.branch.local_counterpart().as_str().to_owned(),
            );
        }
        held
    }
}

/// One commit's, or a merge of commits', `rwv.toml` as a table and lock
/// entries, each `None` where some commit holds none that reads.
struct Values {
    table: Option<toml::Table>,
    lock: Option<BTreeMap<RepoPath, LockEntry>>,
    unsettled: Unsettled,
    unsettled_pins: BTreeSet<RepoPath>,
}

impl Values {
    /// What commits sharing no history merge over: no file.
    fn nothing() -> Self {
        Self {
            table: Some(toml::Table::new()),
            lock: Some(BTreeMap::new()),
            unsettled: Unsettled::default(),
            unsettled_pins: BTreeSet::new(),
        }
    }
}

struct Reader<'a> {
    vcs: &'a dyn Vcs,
    dir: &'a Path,
    history: &'a dyn History,
    locks: bool,
}

impl Reader<'_> {
    fn lock(&self, commit: &CommitId) -> anyhow::Result<Option<BTreeMap<RepoPath, LockEntry>>> {
        if !self.locks {
            return Ok(None);
        }
        Ok(crate::land::lock_at(self.vcs, self.dir, commit)?.map(|lock| lock.repositories))
    }

    fn at(&self, commit: &CommitId) -> anyhow::Result<Values> {
        let table = crate::vcs::text_at(self.vcs, self.dir, commit, Manifest::FILE_NAME)
            .and_then(|text| Manifest::reads_at_commit(&text))
            .map(|manifest| manifest.whole())
            .transpose()?;
        Ok(Values {
            table,
            lock: self.lock(commit)?,
            unsettled: Unsettled::default(),
            unsettled_pins: BTreeSet::new(),
        })
    }

    /// The merge of `bases`, which are none of them in another's history:
    /// the first, merged with each next over the merge of their own merge
    /// bases.
    fn merged(&self, bases: &[CommitId]) -> anyhow::Result<Values> {
        let Some((first, rest)) = bases.split_first() else {
            return Ok(Values::nothing());
        };
        let mut merged = self.at(first)?;
        let mut taken = vec![first.clone()];
        for next in rest {
            let mut inner = Vec::new();
            for earlier in &taken {
                inner.extend(self.history.merge_bases(earlier, next)?);
            }
            let inner = self.newest(inner)?;
            let base = self.merged(&inner)?;
            merged = three_way(&base, merged, self.at(next)?);
            taken.push(next.clone());
        }
        Ok(merged)
    }

    /// `commits` less each one in the history of another.
    fn newest(&self, mut commits: Vec<CommitId>) -> anyhow::Result<Vec<CommitId>> {
        commits.sort();
        commits.dedup();
        let mut newest = Vec::new();
        for commit in &commits {
            let mut reached = false;
            for other in commits.iter().filter(|other| *other != commit) {
                if self.history.is_ancestor(commit, other)? {
                    reached = true;
                    break;
                }
            }
            if !reached {
                newest.push(commit.clone());
            }
        }
        Ok(newest)
    }
}

/// The value at one entry of the three, each with whether it is unsettled:
/// both sides' where they agree, the side that changed it, and unsettled
/// where a side is or both changed it differently.
fn settle<V: PartialEq + Clone>(
    base: (Option<&V>, bool),
    ours: (Option<&V>, bool),
    theirs: (Option<&V>, bool),
) -> (Option<V>, bool) {
    let (b, base_unsettled) = base;
    let ((o, ours_unsettled), (t, theirs_unsettled)) = (ours, theirs);
    if ours_unsettled || theirs_unsettled {
        return (o.cloned(), true);
    }
    if o == t {
        return (o.cloned(), false);
    }
    if base_unsettled {
        return (o.cloned(), true);
    }
    if o == b {
        (t.cloned(), false)
    } else if t == b {
        (o.cloned(), false)
    } else {
        (o.cloned(), true)
    }
}

fn three_way(base: &Values, ours: Values, theirs: Values) -> Values {
    let mut unsettled = BTreeSet::new();
    let table = match (&base.table, ours.table, &theirs.table) {
        (Some(b), Some(mut o), Some(t)) => {
            let original = o.clone();
            for path in entries(&[b, &original, t]) {
                let (value, open) = settle(
                    (at(b, &path), base.unsettled.holds(&path)),
                    (at(&original, &path), ours.unsettled.holds(&path)),
                    (at(t, &path), theirs.unsettled.holds(&path)),
                );
                put(&mut o, &path, value);
                if open {
                    unsettled.insert(path);
                }
            }
            Some(o)
        }
        _ => None,
    };
    let mut unsettled_pins = BTreeSet::new();
    let lock = match (&base.lock, ours.lock, &theirs.lock) {
        (Some(b), Some(o), Some(t)) => {
            let value =
                |entry: Option<&LockEntry>| entry.and_then(|e| serde_json::to_value(e).ok());
            let members: BTreeSet<&RepoPath> = b.keys().chain(o.keys()).chain(t.keys()).collect();
            let mut merged = BTreeMap::new();
            for member in members {
                let (kept, open) = settle(
                    (
                        value(b.get(member)).as_ref(),
                        base.unsettled_pins.contains(member),
                    ),
                    (
                        value(o.get(member)).as_ref(),
                        ours.unsettled_pins.contains(member),
                    ),
                    (
                        value(t.get(member)).as_ref(),
                        theirs.unsettled_pins.contains(member),
                    ),
                );
                let entry = kept.and_then(|kept| {
                    [o.get(member), t.get(member)]
                        .into_iter()
                        .flatten()
                        .find(|entry| serde_json::to_value(entry).ok().as_ref() == Some(&kept))
                        .cloned()
                });
                if let Some(entry) = entry {
                    merged.insert(member.clone(), entry);
                }
                if open {
                    unsettled_pins.insert(member.clone());
                }
            }
            Some(merged)
        }
        _ => None,
    };
    Values {
        table,
        lock,
        unsettled: Unsettled(unsettled),
        unsettled_pins,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str], input: Option<&str>) -> String {
        use std::io::Write;
        use std::process::Stdio;
        let mut child = crate::git::git_command_in_test()
            .args(["-c", "user.name=T", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("run git");
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.unwrap_or("").as_bytes()).unwrap();
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn pin(n: u8) -> String {
        format!("{n:02x}").repeat(20)
    }

    /// A commit of `parents` whose lock pins `m0` and `m1` at `pins`.
    fn commit(dir: &Path, parents: &[&str], pins: [u8; 2]) -> String {
        let member = |n: usize| {
            format!(
                "[repositories.\"local/m{n}\"]\ntype = \"git\"\nurl = \
                 \"https://example.com/m{n}.git\"\nbranch = \"main\"\nrole = \"owned\"\n"
            )
        };
        let entry = |n: usize| {
            format!(
                "\"local/m{n}\": {{\"type\": \"git\", \"url\": \"https://example.com/m{n}.git\", \
                 \"version\": \"{}\"}}",
                pin(pins[n])
            )
        };
        let manifest = git(
            dir,
            &["hash-object", "-w", "--stdin"],
            Some(&(member(0) + &member(1))),
        );
        let lock = git(
            dir,
            &["hash-object", "-w", "--stdin"],
            Some(&format!(
                "{{\"repositories\": {{{}, {}}}}}\n",
                entry(0),
                entry(1)
            )),
        );
        let tree = git(
            dir,
            &["mktree"],
            Some(&format!(
                "100644 blob {lock}\t{}\n100644 blob {manifest}\t{}\n",
                LockFile::FILE_NAME,
                Manifest::FILE_NAME
            )),
        );
        let mut args = vec!["commit-tree", tree.as_str(), "-m", "c"];
        for parent in parents {
            args.extend(["-p", parent]);
        }
        git(dir, &args, None)
    }

    /// Two bases, one of which moved `m0`'s pin while both moved `m1`'s
    /// apart: the base pins `m0` where it moved, and `m1` nowhere.
    #[test]
    fn the_base_of_two_bases_pins_what_one_moved_and_not_what_both_moved_apart() {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q", "-b", "main"], None);
        let root = commit(dir, &[], [1, 1]);
        let a = commit(dir, &[&root], [2, 2]);
        let b = commit(dir, &[&root], [1, 3]);
        let w = CommitId::parse(&commit(dir, &[&a, &b], [2, 2])).unwrap();
        let t = CommitId::parse(&commit(dir, &[&b, &a], [1, 3])).unwrap();
        let views = &crate::views::Views::new();
        let vcs = crate::git::git_vcs();
        let base = MergeBase::of(vcs.as_ref(), views, dir, &w, &t)
            .unwrap()
            .unwrap();
        let pins: Vec<(String, String)> = base
            .held()
            .pins
            .iter()
            .map(|(path, pin)| (path.to_string(), pin.to_string()))
            .collect();
        assert_eq!(pins, vec![("local/m0".to_owned(), pin(2))]);
        assert!(base.unsettled().settles(&["repositories", "local/m1"]));
        let manifest_only = MergeBase::of_manifest(vcs.as_ref(), views, dir, &w, &t)
            .unwrap()
            .unwrap();
        assert!(manifest_only.lock().is_none());
        assert_eq!(manifest_only.text(), base.text());
    }
}
