//! What a store tells beside its commits: the record of a checkout whose
//! folder is gone, whether a branch landed, whether a remote has a commit, and
//! what a person set up in it.

use super::change::{CheckoutAt, RecordAt, RefAt, StoreAt, Thing};
use super::facts::{AtRemote, CheckoutState, CommitAt, GoneRecord, Landed, OwnInStore, Silent};
use super::readers::{Holders, Tips};
use crate::push_branch::upstream_copy_in;
use crate::vcs::{
    all_reached, CommitId, HeldAlone, HeldKind, MadeFrom, RawRefName, RemotesLeft, RunRemoves, Vcs,
    VcsError,
};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

impl Holders {
    /// What the record of a checkout holds whose folder is gone, `state` being
    /// how that checkout stands.
    pub fn gone_record(
        &self,
        vcs: &dyn Vcs,
        at: &CheckoutAt,
        state: &CheckoutState,
        beside: &BTreeSet<Thing>,
    ) -> Result<GoneRecord, VcsError> {
        let its_checkout = Thing::Checkout(at.clone());
        let its_record = Thing::Record(RecordAt::Checkout(at.clone()));
        let mut beside = beside.clone();
        beside.extend([its_checkout, its_record.clone()]);
        let Some(record) = vcs.untouched().record_holds(at, &self.at)? else {
            return Ok(GoneRecord {
                beside,
                ..GoneRecord::default()
            });
        };
        let tips = self.only_here(&its_record, &beside)?.tips.into_iter();
        let (own, others): (Tips, Tips) =
            tips.partition(|(held, _)| held.kind == HeldKind::OfOneCheckout);
        Ok(GoneRecord {
            beside,
            staged: record.staged,
            commits: others.into_iter().map(|(_, commit)| commit).collect(),
            own_refs: own.into_iter().map(|(held, at)| (held.name, at)).collect(),
            stopped: state.stopped.as_ref().map(|stopped| stopped.operation),
            submodule_stores: record.submodule_stores,
        })
    }

    /// Whether `target`, here or in the copy it takes in from, has all of the
    /// branch `at`.
    pub fn landed(&self, at: &RefAt, target: &RawRefName) -> Result<Landed, VcsError> {
        let view = &self.holds.view;
        let copy = upstream_copy_in(view, target, None).map(|(_, tip)| tip.id().clone());
        let here = view.tip(target).cloned();
        let into: BTreeSet<CommitId> = here.into_iter().chain(copy).collect();
        if into.is_empty() {
            let why = format!("no branch {target} is there to have landed into");
            return Err(VcsError::unreadable(&self.at.0, why));
        }
        let tips = self.of_ref(at)?.into_iter().map(|(_, commit)| commit);
        let beyond = self.beyond(tips.collect(), into)?;
        let target = target.clone();
        Ok(match beyond.is_empty() {
            true => Landed::Into(target),
            false => Landed::Not {
                target,
                commits: beyond.into_iter().collect(),
            },
        })
    }

    /// What it has under the names of remotes that `tips` don't reach and that
    /// no server brought, by where it was `made_from`.
    pub fn copies_beyond(&self, tips: &Tips, made_from: &MadeFrom) -> Result<Tips, VcsError> {
        let mut copies = self.refs();
        copies.retain(|(at, _, commit)| match at {
            RefAt::RemoteCopy(at) => {
                !made_from.of_servers.contains(&at.remote) || made_from.pushed.contains(commit)
            }
            _ => false,
        });
        let of = |(_, _, commit): &(_, _, CommitId)| commit.clone();
        let reached = tips.iter().map(|(_, commit)| commit.clone()).collect();
        let beyond = self.beyond(copies.iter().map(of).collect(), reached)?;
        copies.retain(|copy| beyond.contains(&of(copy)));
        Ok(copies
            .into_iter()
            .map(|(_, held, commit)| (held, commit))
            .collect())
    }

    /// Its tags, each with the id of what it names itself.
    pub fn tags(&self) -> BTreeSet<(String, CommitId)> {
        let refs = self.refs().into_iter();
        let refs = refs.map(|(_, held, commit)| (held, commit));
        let objects = self.objects();
        let is_object = |held: &HeldAlone| objects.iter().any(|(object, _)| object == held);
        let on_commits = refs.filter(|(held, _)| !is_object(held));
        let all = on_commits.chain(objects.iter().cloned());
        all.filter(|(held, _)| held.kind == HeldKind::Tag)
            .map(|(held, names)| (held.name, names))
            .collect()
    }

    /// The commits the logs of its checkouts name that neither a ref nor `tips`
    /// reach.
    pub fn logged_beyond(&self, vcs: &dyn Vcs, tips: &Tips) -> Result<Vec<CommitId>, VcsError> {
        let logged = vcs.untouched().logged(&self.at)?;
        let logged = vcs.untouched().held(&self.at, &logged)?;
        let refs = self.refs().into_iter().map(|(_, _, commit)| commit);
        let named = tips.iter().map(|(_, commit)| commit.clone()).chain(refs);
        let beyond = self.beyond(logged.into_iter().collect(), named.collect())?;
        Ok(beyond.into_iter().collect())
    }

    /// Those of `commits` that a branch, a tag or a remote's branch as last
    /// fetched keeps here. A store with a cut history keeps one where it keeps
    /// every one before it, as `of` has them.
    pub fn keeps(
        &self,
        vcs: &dyn Vcs,
        commits: &BTreeSet<CommitId>,
        of: &Holders,
        is_cut: bool,
    ) -> Result<BTreeSet<CommitId>, VcsError> {
        let ids: Vec<CommitId> = commits.iter().cloned().collect();
        let has = BTreeSet::from_iter(vcs.untouched().held(&self.at, &ids)?);
        let named = |at: &RefAt| {
            matches!(
                at,
                RefAt::Branch(_) | RefAt::Tag { .. } | RefAt::RemoteCopy(_)
            )
        };
        let refs = self.refs().into_iter();
        let named: BTreeSet<CommitId> = refs
            .filter(|(at, _, _)| named(at))
            .map(|(_, _, commit)| commit)
            .collect();
        let beyond = self.beyond(has.clone(), named.clone())?;
        let mut kept: BTreeSet<CommitId> = has.difference(&beyond).cloned().collect();
        if is_cut {
            let named = named.iter().map(|id| id.as_str().to_owned()).collect();
            let all = all_reached(&self.store, &named)?;
            let mut whole = BTreeSet::new();
            for id in kept {
                let up_to_it = of.beyond(BTreeSet::from([id.clone()]), BTreeSet::new())?;
                if up_to_it.iter().all(|commit| all.contains(commit.as_str())) {
                    whole.insert(id);
                }
            }
            kept = whole;
        }
        Ok(kept)
    }

    /// Whether a remote that stays has each of `asked`, asked now, `run` being
    /// all that goes. One that hasn't answered `by` then gave no answer.
    /// Where that leaves some, this store is brought the commits its branches
    /// have there and it hasn't, which tell what they lead to; no ref moves.
    /// One with a cut history has a commit where it has every one before it too.
    /// `as_fetched`, each that isn't on this machine is told by its branches as
    /// last fetched instead, which say nothing of its tags.
    pub fn at_remote(
        &self,
        vcs: &dyn Vcs,
        asked: &OfAStore,
        run: &RunRemoves,
        (by, as_fetched): (Instant, bool),
    ) -> Result<RemotesTell, VcsError> {
        let OfAStore { commits, objects } = asked;
        let left = RemotesLeft::read(&self.store, run)?;
        let mut without: BTreeMap<CommitId, Vec<Silent>> =
            asked.all().map(|id| (id.clone(), Vec::new())).collect();
        let mut found = BTreeMap::new();
        let mut tags = BTreeSet::new();
        let mut is_one_unasked = false;
        for remote in left.view.remotes.iter().filter(|r| !r.urls.is_empty()) {
            let copies = remote.copies.values().cloned().collect();
            let remote = &remote.handle;
            if as_fetched && !left.here.contains(remote) {
                is_one_unasked = true;
                if !left.unsettled.contains(remote) {
                    let beyond = self.beyond(commits.clone(), copies)?;
                    let theirs = commits.difference(&beyond);
                    found.extend(theirs.map(|id| (id.clone(), remote.clone())));
                }
                continue;
            }
            let silent = |why: VcsError| Silent {
                remote: remote.clone(),
                why: why.cause(),
            };
            let refs = match self.store.ask_remote(remote, Some(by)) {
                Ok(refs) => refs,
                Err(why) => {
                    let silent = silent(why);
                    without.values_mut().for_each(|by| by.push(silent.clone()));
                    continue;
                }
            };
            let cut = left.cut.iter().find(|(cut, _)| cut == remote);
            let all_it_has = match cut {
                Some((_, at)) => Some(all_reached(&vcs.open_store(at)?, &refs.ids)?),
                None => None,
            };
            let named = |id: &CommitId| refs.ids.contains(id.as_str());
            let theirs = objects.iter().filter(|id| named(id));
            found.extend(theirs.map(|id| (id.clone(), remote.clone())));
            let tips: Vec<CommitId> = refs.ids.iter().flat_map(|id| CommitId::parse(id)).collect();
            let known = || vcs.untouched().held(&self.at, &tips);
            let has = |id: &CommitId, known: &[CommitId]| -> Result<bool, VcsError> {
                let asked = BTreeSet::from([id.clone()]);
                Ok(match &all_it_has {
                    Some(all) => {
                        let mut up_to_it = self.beyond(asked, BTreeSet::new())?.into_iter();
                        up_to_it.all(|commit| all.contains(commit.as_str()))
                    }
                    None => {
                        let known = known.iter().cloned().collect();
                        named(id) || !self.beyond(asked, known)?.contains(id)
                    }
                })
            };
            let mut held = known()?;
            let mut left = BTreeSet::new();
            for id in commits {
                match has(id, &held)? {
                    true => drop(found.insert(id.clone(), remote.clone())),
                    false => drop(left.insert(id)),
                }
            }
            tags.extend(refs.tags);
            let is_new = |id: &&CommitId| !held.contains(id);
            let new: Vec<CommitId> = refs.branches.iter().filter(is_new).cloned().collect();
            if left.is_empty() || new.is_empty() || all_it_has.is_some() {
                continue;
            }
            if let Err(why) = self.store.bring_commits(remote, &new, Some(by)) {
                let silent = silent(why);
                for id in left {
                    without.entry(id.clone()).or_default().push(silent.clone());
                }
                continue;
            }
            held = known()?;
            for id in left {
                if has(id, &held)? {
                    found.insert(id.clone(), remote.clone());
                }
            }
        }
        let answers = without.into_iter().map(|(commit, no_answer)| {
            let answer = match found.remove(&commit) {
                Some(remote) => AtRemote::Has(remote),
                None if no_answer.is_empty() => AtRemote::None,
                None => AtRemote::NoAnswer(no_answer),
            };
            let store = self.at.clone();
            (CommitAt { store, commit }, answer)
        });
        Ok(RemotesTell {
            answers: answers.collect(),
            tags,
            is_one_unasked,
        })
    }
}

/// What of a store its remotes are asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct OfAStore {
    pub commits: BTreeSet<CommitId>,
    /// What is no commit.
    pub objects: BTreeSet<CommitId>,
}

impl OfAStore {
    pub fn all(&self) -> impl Iterator<Item = &CommitId> {
        self.commits.iter().chain(&self.objects)
    }

    pub fn is_empty(&self) -> bool {
        self.commits.is_empty() && self.objects.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct RemotesTell {
    pub answers: Vec<(CommitAt, AtRemote)>,
    /// The tags of those that answered.
    pub tags: BTreeSet<(String, CommitId)>,
    /// A remote was told as last fetched.
    pub is_one_unasked: bool,
}

/// What the person set up in `store`. `per_weave` are the names the enabled
/// integrations generate for each workspace, which rwv has git leave out.
pub fn own_in_store(
    vcs: &dyn Vcs,
    store: &StoreAt,
    per_weave: &BTreeSet<String>,
) -> Result<OwnInStore, VcsError> {
    let mut own = vcs.untouched().own_in_store(store)?;
    own.excludes.retain(|line| {
        let name = line.strip_prefix('/').unwrap_or(line);
        !crate::state_file::is_rwvs_own(name) && !per_weave.contains(name)
    });
    Ok(own)
}

#[cfg(test)]
mod tests {
    use super::super::change::{BranchAt, RemoteBranchAt};
    use super::super::facts::{
        BranchMoved, Digest, Folder, Inside, MovedBy, Parts, PathTexts, Stands, WorkInside, Writes,
    };
    use super::super::on_disk::*;
    use super::*;
    use crate::git::git_vcs;
    use crate::tree_path::TreePath;
    use crate::vcs::{RemoteHandle, StoppedKind};
    use std::path::{Path, PathBuf};

    fn soon() -> Instant {
        Instant::now() + std::time::Duration::from_secs(60)
    }

    impl Weave {
        fn holders(&self) -> Holders {
            Holders::read(git_vcs().as_ref(), &self.store()).unwrap()
        }

        fn gone(&self) -> Result<GoneRecord, VcsError> {
            let vcs = git_vcs();
            let state = self.linked()?;
            let holders = Holders::read(vcs.as_ref(), &self.store())?;
            let at = CheckoutAt(self.feat());
            holders.gone_record(vcs.as_ref(), &at, &state, &BTreeSet::new())
        }

        fn remove_the_folder(&self) {
            std::fs::remove_dir_all(self.feat()).unwrap();
        }
    }

    fn inside(folder: &Path) -> Result<BTreeMap<CheckoutAt, Inside>, VcsError> {
        let folder = Folder(folder.to_path_buf());
        let inside = git_vcs().untouched().repositories_inside(&folder, false)?;
        Ok(inside.0)
    }

    fn of_commits<const N: usize>(commits: [CommitId; N]) -> OfAStore {
        OfAStore {
            commits: BTreeSet::from(commits),
            ..OfAStore::default()
        }
    }

    fn real(path: PathBuf) -> PathBuf {
        crate::path_spelling::resolve(&path).unwrap()
    }

    /// Clone `from` to `to` below `root`, as git does it from a url that names
    /// a folder.
    fn cloned(root: &Path, from: &str, to: &str) -> PathBuf {
        git(root, &["clone", "-q", "--no-local", from, to]);
        root.join(to)
    }

    const ALLOW: [&str; 2] = ["-c", "protocol.file.allow=always"];

    /// `feat` with a submodule `sub` that is committed.
    fn with_a_submodule(weave: &Weave) {
        let library = weave.root.path().join("library");
        std::fs::create_dir(&library).unwrap();
        git(&library, &["init", "-q"]);
        commit(&library, "own", "own\n");
        let add = [
            "submodule",
            "--quiet",
            "add",
            library.to_str().unwrap(),
            "sub",
        ];
        git(&weave.feat(), &[&ALLOW[..], &add].concat());
        git(&weave.feat(), &["commit", "-q", "-m", "sub"]);
    }

    #[test]
    fn the_record_of_a_missing_folder_says_what_was_staged_and_what_only_it_names() {
        let weave = Weave::new();
        with_a_submodule(&weave);
        write(&weave.feat(), "a", "staged\n");
        write(&weave.feat(), "new", "new\n");
        git(&weave.feat(), &["add", "a", "new"]);
        git(&weave.feat(), &["rm", "-q", "--cached", "b"]);
        git(&weave.feat(), &["update-ref", "refs/worktree/mine", "main"]);
        weave.remove_the_folder();
        let record = weave.gone().unwrap();
        assert_eq!(record.staged, ["a", "b", "new"]);
        assert_eq!(record.commits, []);
        assert_eq!(record.own_refs, Vec::new(), "main has that commit");
        assert_eq!(record.stopped, None);
        let sub = StoreAt(real(weave.record().join("modules").join("sub")));
        assert_eq!(record.submodule_stores, [sub]);
    }

    #[test]
    fn the_record_of_a_missing_folder_holds_a_commit_on_no_branch_and_a_stop() {
        let weave = Weave::new();
        let lost = weave.detached("lost\n");
        git(
            &weave.feat(),
            &["update-ref", "refs/worktree/mine", lost.as_str()],
        );
        commit(&weave.clone_dir(), "c", "theirs\n");
        assert!(!try_git(&weave.feat(), &["merge", "main"]).status.success());
        weave.remove_the_folder();
        let record = weave.gone().unwrap();
        assert_eq!(record.commits, std::slice::from_ref(&lost));
        let mine = "refs/worktree/mine".to_owned();
        assert_eq!(record.own_refs, [(mine, lost)]);
        assert_eq!(record.stopped, Some(StoppedKind::Merge));
    }

    #[test]
    fn a_record_that_holds_nothing_and_none_at_all_are_empty_and_a_broken_one_is_unread() {
        let weave = Weave::new();
        let bare = [
            "worktree",
            "add",
            "-q",
            "--no-checkout",
            "-b",
            "bare",
            "../bare",
        ];
        git(&weave.clone_dir(), &bare);
        let vcs = git_vcs();
        let of = |name: &str| {
            let at = CheckoutAt(weave.root.path().join(name));
            vcs.untouched().record_holds(&at, &weave.store())
        };
        let empty = crate::vcs::RecordHolds::default();
        assert_eq!(of("bare").unwrap(), Some(empty));
        assert_eq!(of("never").unwrap(), None);
        weave.remove_the_folder();
        let gone = weave.gone().unwrap();
        let beside = gone.beside.clone();
        let nothing = GoneRecord {
            beside,
            ..GoneRecord::default()
        };
        assert_eq!(gone, nothing);

        std::fs::write(weave.record().join("index"), "no index").unwrap();
        weave.gone().unwrap_err();
        std::fs::rename(weave.store().0, weave.root.path().join("away")).unwrap();
        of("feat").unwrap_err();
    }

    #[test]
    fn each_repository_inside_is_told_with_its_store_and_whether_work_is_possible() {
        let weave = Weave::new();
        with_a_submodule(&weave);
        let (root, feat) = (weave.root.path(), weave.feat());
        commit(&feat, ".gitignore", "target/\n");
        let fetched = cloned(root, "library", "feat/fetched");
        git(&fetched, &["tag", "v1"]);
        let tagged = cloned(root, "library", "feat/tagged");
        git(&tagged, &["tag", "-a", "mine", "-m", "mine"]);
        let own = cloned(root, "library", "feat/target/deep/own");
        commit(&own, "mine", "mine\n");
        let elsewhere = feat.join("elsewhere");
        let add = ["worktree", "add", "-q", "--detach"];
        git(
            &root.join("library"),
            &[&add[..], &[elsewhere.to_str().unwrap()]].concat(),
        );
        let bare = [
            "clone",
            "-q",
            "--bare",
            "--no-local",
            "library",
            "feat/bare",
        ];
        git(root, &bare);
        std::fs::create_dir(root.join("aside")).unwrap();
        git(&root.join("aside"), &["init", "-q"]);
        crate::symlink::create(
            &root.join("aside"),
            &feat.join("link"),
            crate::symlink::LinkTarget::Directory,
        )
        .unwrap();

        let from_here = WorkInside::OnlyFetched {
            from_a_folder_here: true,
        };
        let told = |store: PathBuf, store_is_inside, submodule, work| Inside {
            store: StoreAt(real(store)),
            store_is_inside,
            submodule,
            work,
        };
        let sub = weave.record().join("modules").join("sub");
        let expected = [
            ("sub", told(sub, true, true, from_here)),
            (
                "fetched",
                told(feat.join("fetched/.git"), true, false, from_here),
            ),
            (
                "tagged",
                told(tagged.join(".git"), true, false, WorkInside::Possible),
            ),
            (
                "target/deep/own",
                told(own.join(".git"), true, false, WorkInside::Possible),
            ),
            (
                "elsewhere",
                told(
                    root.join("library/.git"),
                    false,
                    false,
                    WorkInside::Possible,
                ),
            ),
            (
                "bare",
                told(feat.join("bare"), true, false, WorkInside::Possible),
            ),
        ];
        let expected = expected.map(|(path, inside)| (CheckoutAt(feat.join(path)), inside));
        assert_eq!(inside(&feat).unwrap(), BTreeMap::from(expected));
        assert_eq!(inside(&feat.join("target")).unwrap().len(), 1);
        assert_eq!(inside(&feat.join("link")).unwrap(), BTreeMap::new());
        assert_eq!(inside(&feat.join("a")).unwrap(), BTreeMap::new());
    }

    #[test]
    fn a_submodules_store_without_a_checkout_goes_with_its_parents_record() {
        let weave = Weave::new();
        with_a_submodule(&weave);
        let sub = weave.feat().join("sub");
        commit(&sub, "mine", "mine\n");
        git(
            &weave.feat(),
            &["submodule", "--quiet", "deinit", "--force", "sub"],
        );
        let store = real(weave.record().join("modules").join("sub"));
        let told = Inside {
            store: StoreAt(store.clone()),
            store_is_inside: true,
            submodule: true,
            work: WorkInside::Possible,
        };
        let at = CheckoutAt(store.clone());
        let expected = BTreeMap::from([(at.clone(), told)]);
        assert_eq!(inside(&weave.feat()).unwrap(), expected);

        let vcs = git_vcs();
        let state = vcs.untouched().checkout_state(&at, None).unwrap().0;
        let store = StoreAt(store);
        assert_eq!(state.stands, Stands::HomeOf { store });
        assert_eq!(texts_in(&at.0).unwrap().all().unwrap(), &BTreeMap::new());
    }

    #[test]
    fn a_broken_repository_inside_may_hold_work_and_is_not_told_as_the_one_around_it() {
        let weave = Weave::new();
        let fetched = cloned(weave.root.path(), "clone", "outer");
        cloned(weave.root.path(), "clone", "outer/broken");
        std::fs::remove_file(fetched.join("broken/.git/HEAD")).unwrap();
        let inside = inside(&fetched).unwrap();
        let broken = &inside[&CheckoutAt(fetched.join("broken"))];
        assert_eq!(broken.work, WorkInside::Possible);
        assert!(broken.store_is_inside && !broken.submodule);
    }

    #[test]
    fn a_repository_in_one_that_does_not_read_may_be_a_submodule_of_it() {
        let weave = Weave::new();
        let outer = cloned(weave.root.path(), "clone", "outer");
        cloned(weave.root.path(), "clone", "outer/broken");
        cloned(weave.root.path(), "clone", "outer/broken/deeper");
        let deeper = CheckoutAt(outer.join("broken/deeper"));
        assert!(!inside(&outer).unwrap()[&deeper].submodule);
        std::fs::remove_file(outer.join("broken/.git/HEAD")).unwrap();
        assert!(inside(&outer).unwrap()[&deeper].submodule);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_does_not_open_or_does_not_stand_is_not_one_without_repositories() {
        let weave = Weave::new();
        write(&weave.feat(), "closed/x", "x\n");
        inside(&weave.root.path().join("never")).unwrap_err();
        let _closed = Closed::new(weave.feat().join("closed"));
        inside(&weave.feat()).unwrap_err();
    }

    fn own(store: &Path) -> Result<OwnInStore, VcsError> {
        let per_weave = BTreeSet::from(["app.code-workspace".to_owned()]);
        super::own_in_store(
            git_vcs().as_ref(),
            &StoreAt(store.to_path_buf()),
            &per_weave,
        )
    }

    #[test]
    fn a_store_as_git_and_rwv_make_it_holds_nothing_of_a_persons_and_what_was_added_is_told() {
        let weave = Weave::new();
        with_a_submodule(&weave);
        let clone = cloned(weave.root.path(), "clone", "again");
        git(
            &clone,
            &["switch", "-q", "-c", "mine", "--track", "origin/main"],
        );
        git(&clone, &["config", "rwv.url-remote", "acme"]);
        git(
            &clone,
            &["config", "remote.acme.url", "https://host.example/a"],
        );
        git(
            &clone,
            &["config", "merge.rwv-lock.driver", "rwv merge-driver"],
        );
        let rwvs_lines = [".rwv-owned-digests", "/app.code-workspace"];
        for line in rwvs_lines {
            crate::workweave_index::ensure_ignored_in_dir(&clone, line).unwrap();
        }
        assert_eq!(own(&clone.join(".git")).unwrap(), OwnInStore::default());

        write(&clone, ".git/hooks/pre-push", "#!/bin/sh\n");
        git(&clone, &["config", "Core.HooksPath", "hooks"]);
        git(
            &clone,
            &["config", "remote.fork.url", "https://host.example/b"],
        );
        git(&clone, &["config", "include.path", "mine"]);
        git(&clone, &["config", "http.extraHeader", "a secret"]);
        git(&clone, &["config", "user.name", "Ada = Lovelace"]);
        write(&clone, ".git/mine", "[user]\n\tname = me\n");
        crate::workweave_index::ensure_ignored_in_dir(&clone, "scratch/").unwrap();
        let mine = OwnInStore {
            hooks: vec!["pre-push".to_owned()],
            config: vec![
                "core.hookspath".to_owned(),
                "http.extraheader".to_owned(),
                "include.path".to_owned(),
                "remote.fork.url".to_owned(),
            ],
            excludes: vec!["scratch/".to_owned()],
            identity: vec!["user.name=Ada = Lovelace".to_owned()],
        };
        assert_eq!(own(&clone.join(".git")).unwrap(), mine);
    }

    #[test]
    fn a_hook_from_the_persons_own_template_is_that_templates_until_it_is_changed() {
        let weave = Weave::new();
        let template = weave.root.path().join("template");
        write(&template, "hooks/commit-msg", "#!/bin/sh\n");
        let clone = weave.clone_dir();
        let template = template.to_str().unwrap();
        git(&clone, &["config", "init.templateDir", template]);
        write(&clone, ".git/hooks/commit-msg", "#!/bin/sh\n");
        assert_eq!(
            own(&clone.join(".git")).unwrap().hooks,
            Vec::<String>::new()
        );
        write(&clone, ".git/hooks/commit-msg", "#!/bin/sh\necho mine\n");
        assert_eq!(own(&clone.join(".git")).unwrap().hooks, ["commit-msg"]);
    }

    #[cfg(unix)]
    #[test]
    fn what_does_not_read_in_a_store_is_not_told_as_nothing_set_up() {
        let weave = Weave::new();
        let store = weave.store().0;
        for part in ["hooks", "info/exclude"] {
            if !store.join(part).exists() {
                write(&store, part, "");
            }
            let _closed = Closed::new(store.join(part));
            own(&store).unwrap_err();
        }
        own(&store.join("never")).unwrap_err();
        std::fs::write(store.join("config"), "[core\n").unwrap();
        own(&store).unwrap_err();
    }

    #[test]
    fn a_branch_landed_where_its_target_or_the_copy_that_takes_in_from_has_all_of_it() {
        let weave = Weave::new();
        let main = RawRefName::new("main");
        let landed = |weave: &Weave| weave.holders().landed(&weave.branch("feat"), &main);
        assert_eq!(landed(&weave).unwrap(), Landed::Into(main.clone()));
        let one = commit(&weave.feat(), "c", "one\n");
        let not = Landed::Not {
            target: main.clone(),
            commits: vec![one.clone()],
        };
        assert_eq!(landed(&weave).unwrap(), not);

        let copy = ["update-ref", "refs/remotes/origin/main", one.as_str()];
        git(&weave.clone_dir(), &copy);
        git(&weave.clone_dir(), &["config", "remote.origin.url", "x"]);
        assert_eq!(landed(&weave).unwrap(), Landed::Into(main.clone()));
        let of_copy = RefAt::RemoteCopy(RemoteBranchAt {
            store: weave.store(),
            remote: RemoteHandle::new("origin"),
            branch: main.clone(),
        });
        let holders = weave.holders();
        let feat = RawRefName::new("feat");
        assert_eq!(holders.landed(&of_copy, &feat).unwrap(), Landed::Into(feat));
        let never = RawRefName::new("never");
        holders.landed(&of_copy, &never).unwrap_err();
        let gone = RefAt::Branch(BranchAt {
            store: weave.store(),
            branch: never,
        });
        holders.landed(&gone, &main).unwrap_err();
    }

    #[test]
    fn a_remote_has_a_commit_only_where_it_answers_so_now() {
        let weave = Weave::new();
        let root = weave.root.path();
        git(
            root,
            &["init", "-q", "--bare", "--initial-branch=main", "remote"],
        );
        let clone = weave.clone_dir();
        let remote = root.join("remote");
        git(
            &clone,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        let pushed = commit(&clone, "c", "pushed\n");
        let tip = commit(&clone, "c", "its tip\n");
        git(&clone, &["push", "-q", "origin", "main"]);
        let mine = commit(&clone, "c", "mine\n");
        let origin = RemoteHandle::new("origin");
        let asked = |run: &RunRemoves| -> Vec<AtRemote> {
            let each = [&pushed, &tip, &mine];
            let commits = of_commits(each.map(Clone::clone));
            let told =
                weave
                    .holders()
                    .at_remote(git_vcs().as_ref(), &commits, run, (soon(), false));
            let answers = told.unwrap().answers;
            let of = |id: &CommitId| answers.iter().find(|(at, _)| at.commit == *id);
            each.map(|id| of(id).unwrap().1.clone()).to_vec()
        };
        let stays = RunRemoves::default();
        let has = || AtRemote::Has(origin.clone());
        assert_eq!(asked(&stays), [has(), has(), AtRemote::None]);
        let (vcs, commits) = (git_vcs(), of_commits([tip.clone()]));
        let holders = weave.holders();
        let too_late = holders.at_remote(vcs.as_ref(), &commits, &stays, (Instant::now(), false));
        let silent = match &too_late.unwrap().answers[0].1 {
            AtRemote::NoAnswer(silent) => silent.clone(),
            answered => panic!("{answered:?}"),
        };
        assert_eq!(silent[0].remote, origin);
        assert!(!silent[0].why.is_empty());

        let mut goes = RunRemoves::default();
        goes.add(&remote);
        assert_eq!(
            asked(&goes),
            [AtRemote::None, AtRemote::None, AtRemote::None]
        );

        let other = cloned(root, "remote", "other");
        commit(&other, "d", "unknown here\n");
        git(&other, &["tag", "theirs"]);
        git(&other, &["push", "-q", "origin", "HEAD:main", "theirs"]);
        for set in [
            ["fetch.prune", "true"],
            ["fetch.pruneTags", "true"],
            ["fetch.writeCommitGraph", "true"],
            ["remote.origin.tagOpt", "--tags"],
        ] {
            git(&clone, &[&["config"], &set[..]].concat());
        }
        git(&clone, &["tag", "mine-alone"]);
        git(&clone, &["update-ref", "refs/remotes/origin/gone", "HEAD"]);
        write(&clone, ".git/FETCH_HEAD", "of my own fetch\n");
        let named = || {
            let last = std::fs::read(clone.join(".git/FETCH_HEAD")).unwrap();
            (git(&clone, &["for-each-ref"]), last)
        };
        let before = named();
        assert_eq!(asked(&stays), [has(), has(), AtRemote::None]);
        assert_eq!(named(), before);
        let theirs = CommitId::parse(&git(&other, &["rev-parse", "HEAD"])).unwrap();
        let brought = git_vcs().untouched().held(&weave.store(), &[theirs]);
        assert_eq!(brought.unwrap().len(), 1);

        git(&clone, &["update-ref", "-d", "refs/remotes/origin/gone"]);
        let far = "ssh://nowhere.invalid/remote";
        git(&clone, &["config", "remote.origin.url", far]);
        let each = of_commits([pushed.clone(), tip.clone(), mine.clone()]);
        let as_fetched = || -> Vec<AtRemote> {
            let holders = weave.holders();
            let told = holders.at_remote(git_vcs().as_ref(), &each, &stays, (soon(), true));
            let told = told.unwrap();
            assert!(told.is_one_unasked);
            let told = told.answers;
            let of = |id: &CommitId| told.iter().find(|(at, _)| at.commit == *id);
            [&pushed, &tip, &mine]
                .map(|id| of(id).unwrap().1.clone())
                .to_vec()
        };
        assert_eq!(as_fetched(), [has(), has(), AtRemote::None]);
        git(
            &clone,
            &["config", "remote.origin.pushurl", "ssh://other.invalid/x"],
        );
        assert_eq!(
            as_fetched(),
            [AtRemote::None, AtRemote::None, AtRemote::None]
        );
        git(&clone, &["config", "--unset", "remote.origin.pushurl"]);

        let cut = ["clone", "-q", "--bare", "--depth=1"];
        let from = format!("file://{}", clone.display());
        git(root, &[&cut[..], &[&from, "cut"]].concat());
        let url = root.join("cut");
        git(
            &clone,
            &["config", "remote.origin.url", url.to_str().unwrap()],
        );
        assert_eq!(
            asked(&stays),
            [AtRemote::None, AtRemote::None, AtRemote::None]
        );
        git(&url, &["fetch", "-q", "--unshallow", &from]);
        assert_eq!(asked(&stays), [has(), has(), has()]);
        git(
            &clone,
            &["config", "remote.origin.url", remote.to_str().unwrap()],
        );

        assert!(try_git(&clone, &["cat-file", "-e", "origin/main^{commit}"])
            .status
            .success());

        git(
            &clone,
            &["config", "remote.origin.url", "ssh://127.0.0.1:1/x"],
        );
        let is_silent = |it: &AtRemote| matches!(it, AtRemote::NoAnswer(_));
        assert!(asked(&stays).iter().all(is_silent));
    }

    fn moved(weave: &Weave) -> Result<BranchMoved, VcsError> {
        let at = CheckoutAt(weave.feat());
        git_vcs().untouched().branch_moved(&at)
    }

    #[test]
    fn a_branch_moved_without_its_files_is_told_with_where_they_stand() {
        let weave = Weave::new();
        let (clone, feat) = (weave.clone_dir(), weave.feat());
        let first = commit(&feat, "c", "one\n");
        let second = commit(&feat, "c", "two\n");
        let yes = |by, files_at: &CommitId, contains_files_at| BranchMoved::Yes {
            by,
            files_at: files_at.clone(),
            contains_files_at,
        };
        assert_eq!(moved(&weave).unwrap(), BranchMoved::No);

        let point_at = |dir: &Path, at: &CommitId| {
            git(dir, &["update-ref", "refs/heads/feat", at.as_str()]);
        };
        point_at(&clone, &first);
        let back = yes(MovedBy::Elsewhere, &second, false);
        assert_eq!(moved(&weave).unwrap(), back);
        git(&feat, &["reset", "-q", "--hard"]);
        assert_eq!(moved(&weave).unwrap(), BranchMoved::No);
        point_at(&clone, &second);
        assert_eq!(
            moved(&weave).unwrap(),
            yes(MovedBy::Elsewhere, &first, true)
        );
        git(&feat, &["reset", "-q", "--hard"]);
        point_at(&feat, &first);
        let here = yes(MovedBy::HereWithoutMessage, &second, false);
        assert_eq!(moved(&weave).unwrap(), here);
        git(&feat, &["reset", "-q", "--soft", second.as_str()]);
        assert_eq!(
            moved(&weave).unwrap(),
            BranchMoved::No,
            "its files are at it"
        );
    }

    /// `feat` moved from outside to a commit with other texts at six paths, its
    /// files left where they stood: the commit they stand at, and that one.
    fn moved_from_outside(weave: &Weave) -> [CommitId; 2] {
        let feat = weave.feat();
        with_a_submodule(weave);
        for path in ["edited", "taken", "gone", "staged"] {
            commit(&feat, path, "old\n");
        }
        let left = commit(&feat, "moved", "old\n");
        for path in ["edited", "taken", "moved", "staged"] {
            write(&feat, path, "new\n");
        }
        write(&feat, "in/added", "new\n");
        git(&feat, &["rm", "-q", "gone"]);
        commit(&feat.join("sub"), "own", "next\n");
        git(&feat, &["add", "-A"]);
        git(&feat, &["commit", "-q", "-m", "next"]);
        let to = CommitId::parse(&git(&feat, &["rev-parse", "HEAD"])).unwrap();
        git(&feat, &["reset", "-q", "--hard", left.as_str()]);
        git(&feat.join("sub"), &["reset", "-q", "--hard", "HEAD~1"]);
        let moves = ["update-ref", "refs/heads/feat", to.as_str()];
        git(&weave.clone_dir(), &moves);
        [left, to]
    }

    fn differing_from(weave: &Weave, files_at: &CommitId) -> BTreeMap<TreePath, PathTexts> {
        let (vcs, at) = (git_vcs(), CheckoutAt(weave.feat()));
        let texts =
            super::super::readers::texts(vcs.as_ref(), &at, Some(files_at), &BTreeSet::new(), None);
        texts.unwrap().all().unwrap().clone()
    }

    #[test]
    fn files_left_behind_differ_only_where_somebody_changed_them() {
        let weave = Weave::new();
        let feat = weave.feat();
        let [left, _] = moved_from_outside(&weave);
        assert_eq!(differing_from(&weave, &left), BTreeMap::new());

        write(&feat, "edited", "mine\n");
        write(&feat, "taken", "new\n");
        write(&feat, "staged", "mine\n");
        git(&feat, &["add", "staged"]);
        write(&feat, "staged", "old\n");
        write(&feat, "a", "mine\n");
        write(&feat, "in/added", "mine\n");
        let one = |committed: &str, staged: &str, file: &str| {
            use super::super::fixture::whole;
            whole(committed, staged, file)
        };
        let expected = [
            ("edited", one("old\n", "old\n", "mine\n")),
            ("staged", one("old\n", "mine\n", "old\n")),
            ("a", one("a\n", "a\n", "mine\n")),
            ("in/added", one("", "", "mine\n")),
        ];
        let expected = expected.map(|(path, texts)| (TreePath::from(path), texts));
        assert_eq!(differing_from(&weave, &left), BTreeMap::from(expected));
    }

    #[test]
    fn a_move_from_one_commit_to_another_writes_each_path_they_have_otherwise() {
        use super::super::fixture::brings;
        let weave = Weave::new();
        let [left, to] = moved_from_outside(&weave);
        let at = CheckoutAt(weave.feat());
        let writes = git_vcs().untouched().move_writes(&at, &left, &to).unwrap();
        let changed = ["edited", "moved", "staged", "taken"].map(|path| (path, "old\n", "new\n"));
        let others = [("gone", "old\n", ""), ("in/added", "", "new\n")];
        let paths = changed.into_iter().chain(others);
        let recorded = |content: &str| {
            std::fs::write(weave.feat().join("probe"), content).unwrap();
            let id = git(&weave.feat(), &["hash-object", "probe"]);
            Digest::recorded(id.as_str().to_owned())
        };
        let paths = paths.map(|(path, from, to)| {
            let mut brings = brings(from, to);
            for (text, content) in [(&mut brings.from, from), (&mut brings.to, to)] {
                if let Some(text) = text {
                    text.digest = recorded(content);
                }
            }
            (TreePath::from(path), Parts::Whole(brings))
        });
        let expected = Writes {
            from: left.clone(),
            to,
            paths: paths.collect(),
            submodules: BTreeSet::from(["sub".into()]),
        };
        assert_eq!(writes, expected);
        let none = git_vcs()
            .untouched()
            .move_writes(&at, &left, &left)
            .unwrap();
        assert_eq!((none.paths.len(), none.submodules.len()), (0, 0));
    }

    #[test]
    fn a_submodule_whose_branch_was_moved_under_it_stands_where_its_files_do() {
        let weave = Weave::new();
        with_a_submodule(&weave);
        let sub = weave.feat().join("sub");
        git(&sub, &["switch", "-q", "-c", "work"]);
        let before = git(&sub, &["rev-parse", "HEAD"]);
        let ahead = commit(&sub, "own", "ahead\n");
        git(&sub, &["branch", "ahead"]);
        git(&sub, &["reset", "-q", "--hard", &before]);
        assert_eq!(weave.differing(), BTreeMap::new());
        let point_at = |id: &str| git(&sub, &["update-ref", "refs/heads/work", id]);
        point_at(ahead.as_str());
        assert_eq!(weave.differing(), BTreeMap::new());
        git(&sub, &["reset", "-q", "--hard"]);
        assert!(weave.differing().contains_key("sub"));
    }

    #[test]
    fn a_store_without_a_checkout_has_no_files_its_branch_could_leave_behind() {
        let weave = Weave::new();
        let bare = weave.root.path().join("bare");
        let from = weave.clone_dir();
        let clone = ["clone", "-q", "--bare", from.to_str().unwrap(), "bare"];
        git(weave.root.path(), &clone);
        let moved = git_vcs().untouched().branch_moved(&CheckoutAt(bare));
        assert_eq!(moved.unwrap(), BranchMoved::No);
    }

    #[test]
    fn without_a_log_nobody_can_tell_where_edited_files_stand() {
        let weave = Weave::new();
        let log = weave.record().join("logs").join("HEAD");
        std::fs::remove_file(&log).unwrap();
        assert_eq!(moved(&weave).unwrap(), BranchMoved::No);
        write(&weave.feat(), "a", "mine\n");
        assert_eq!(moved(&weave).unwrap(), BranchMoved::NoLog);
        std::fs::create_dir(&log).unwrap();
        moved(&weave).unwrap_err();
        weave.remove_the_folder();
        moved(&weave).unwrap_err();
    }

    #[test]
    fn a_commit_its_parent_records_is_not_only_in_the_submodule() {
        let weave = Weave::new();
        with_a_submodule(&weave);
        let feat = weave.feat();
        let sub = feat.join("sub");
        git(&sub, &["switch", "-q", "--detach"]);
        let recorded = commit(&sub, "mine", "recorded\n");
        git(&feat, &["add", "sub"]);
        let vcs = git_vcs();
        let store = StoreAt(weave.record().join("modules").join("sub"));
        let only_in_it = || {
            let parent = CheckoutAt(feat.clone());
            let holders = Holders::of_submodule(vcs.as_ref(), &store, &parent, "sub").unwrap();
            let this = Thing::Inside(CheckoutAt(sub.clone()));
            commits(holders.only_here(&this, &BTreeSet::new()).unwrap())
        };
        assert_eq!(only_in_it(), []);
        let next = commit(&sub, "mine", "next\n");
        assert_eq!(only_in_it(), [next]);
        git(&feat, &["commit", "-q", "-m", "recorded"]);
        git(&feat, &["rm", "-q", "--cached", "sub"]);
        git(&sub, &["reset", "-q", "--hard", recorded.as_str()]);
        assert_eq!(only_in_it(), [], "the commit has it still");
    }

    #[test]
    fn reading_what_a_store_tells_leaves_each_file_as_it_was() {
        let weave = Weave::new();
        with_a_submodule(&weave);
        cloned(weave.root.path(), "clone", "feat/fetched");
        let kept = weave.root.path().join("clone");
        git(&kept, &["remote", "add", "origin", "../library"]);
        write(&weave.feat(), "a", "a\n");
        let before = everything_below(weave.root.path());
        inside(&weave.feat()).unwrap();
        own(&weave.store().0).unwrap();
        moved(&weave).unwrap();
        weave.gone().unwrap();
        let holders = weave.holders();
        let main = RawRefName::new("main");
        holders.landed(&weave.branch("feat"), &main).unwrap();
        assert_eq!(everything_below(weave.root.path()), before);
    }

    #[test]
    fn nothing_a_partial_clone_lacks_is_fetched_to_answer() {
        let weave = Weave::new();
        let (root, there) = (weave.root.path(), weave.clone_dir());
        commit(&there, "rwv.lock", "old\n");
        commit(&there, "rwv.lock", "new\n");
        git(&there, &["config", "uploadpack.allowFilter", "true"]);
        git(&there, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
        let url = format!("file://{}", there.display());
        let partial = ["clone", "-q", "--filter=blob:none", &url, "partial"];
        git(root, &partial);
        let old = CommitId::parse(&git(&there, &["rev-parse", "main~1"])).unwrap();
        let first = CommitId::parse(&git(&there, &["rev-parse", "main~2"])).unwrap();
        let unknown = commit(&there, "d", "unknown there\n");

        let vcs = git_vcs();
        let store = StoreAt(root.join("partial/.git"));
        let read = vcs.untouched();
        let before = everything_below(root);
        let texts = |at: &CommitId| read.texts_at(&store, std::slice::from_ref(at), "rwv.lock");
        texts(&old).unwrap_err();
        assert_eq!(texts(&first).unwrap(), [None]);
        let ids = [old.clone(), unknown.clone()];
        assert_eq!(read.held(&store, &ids).unwrap(), ids[..1]);
        assert_eq!(everything_below(root), before);
    }
}
