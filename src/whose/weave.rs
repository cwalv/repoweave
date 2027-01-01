//! The facts of a thing that the weave round it tells: where its place leads,
//! what stands on it, and what stands at a workweave's root.

use super::change::{CheckoutAt, RefAt, RootAt, StoreAt, Thing};
use super::facts::{Folder, Leads, ListedBy, OnRef, OnStore, PlaceOf, RootEntries, Stands};
use super::readers::{is_same_place, takes_the_ref, Holders};
use super::removal::store_at;
use crate::manifest::{LockFile, Manifest, RepoPath};
use crate::naming::ProjectName;
use crate::path_spelling::CanonicalPath;
use crate::records::{BranchName, Entry, View};
use crate::shared_members::projects_sharing;
use crate::vcs::{project_vcs, CommitId, Vcs};
use crate::workspace::{self, WorkweaveMarker};
use anyhow::Context;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// `root` is the workspace that `at` lies in.
pub fn leads(at: &Folder, root: &RootAt) -> anyhow::Result<Leads> {
    let below = at.0.strip_prefix(&root.0);
    below.with_context(|| format!("{at} does not lie in {root}"))?;
    if workspace::link_below(&root.0, &at.0).is_none() {
        return Ok(Leads::WhereItStands);
    }
    let real = CanonicalPath::of(&at.0);
    for around in real.as_path().ancestors().skip(1) {
        let projects = workspace::projects_dir(around);
        projects
            .try_exists()
            .with_context(|| format!("failed to look for {}", projects.display()))?;
    }
    let whose = match workspace::another_around(&root.0, real.as_path()) {
        None => PlaceOf::NobodyElse,
        Some(other) => {
            let ours = primary_of(&root.0)?;
            let theirs = primary_of(&other)?;
            match (ours == theirs, is_same_place(&other, &theirs)) {
                (true, true) => PlaceOf::ThePrimary,
                (true, false) => PlaceOf::Workweave(other),
                (false, _) => PlaceOf::OtherWeave(other),
            }
        }
    };
    let to = real.into_path_buf();
    Ok(Leads::ThroughLink { to, whose })
}

/// The weave a workspace is of, by the place of its primary.
fn primary_of(root: &Path) -> anyhow::Result<PathBuf> {
    Ok(match WorkweaveMarker::read(root)? {
        Some(marker) => marker.primary().as_path().to_path_buf(),
        None => CanonicalPath::of(root).into_path_buf(),
    })
}

/// The projects of the weave whose primary is `primary`, or why one of them
/// can't even be named.
fn projects_of(primary: &Path) -> anyhow::Result<Vec<ProjectName>> {
    let dir = workspace::projects_dir(primary);
    std::fs::read_dir(&dir).with_context(|| format!("failed to list {}", dir.display()))?;
    let scan = workspace::scan_projects(primary);
    let unnamed = scan.unnameable.iter().map(|unnamed| &unnamed.dir);
    match scan.unreached.iter().chain(unnamed).next() {
        Some(at) => Err(crate::untokened!(
            EnvironmentPassthrough,
            "no project can be read at {}",
            at.display()
        )),
        None => Ok(scan.projects),
    }
}

/// What stands on the store `of` was read from, whose clone is `home`. `but` is
/// the project it goes for. A borrower is looked for among the clones the
/// projects of the weave at `primary` list and their own: another leaves no
/// trace in the store.
pub fn on_store(
    vcs: &dyn Vcs,
    of: &Holders,
    home: &CheckoutAt,
    primary: &RootAt,
    but: Option<&ProjectName>,
) -> anyhow::Result<OnStore> {
    let mut on_it = OnStore {
        checkouts: of.linked_checkouts().map(CheckoutAt).collect(),
        ..OnStore::default()
    };
    let mut clones = BTreeSet::new();
    for project in projects_of(&primary.0)? {
        let dir = workspace::project_dir(&primary.0, &project);
        let listed = Manifest::from_path(&dir.join(Manifest::FILE_NAME));
        clones.insert(dir);
        let is_other = Some(&project) != but;
        let Ok(manifest) = listed else {
            if is_other {
                on_it.projects.push(ListedBy::MayBe(project));
            }
            continue;
        };
        let members = manifest.iter_repo_paths();
        let places: BTreeMap<PathBuf, &RepoPath> = members
            .map(|member| (primary.0.join(member.as_path()), member))
            .collect();
        let mut others = places.iter().filter(|(at, _)| is_other || **at != home.0);
        if let Some((_, member)) = others.find(|(at, _)| is_same_place(at, &home.0)) {
            on_it.projects.push(match is_other {
                true => ListedBy::Project(project),
                false => ListedBy::AsAnother((*member).clone()),
            });
        }
        clones.extend(places.into_keys());
    }
    for clone in clones {
        let at = CheckoutAt(clone);
        if vcs.untouched().borrows_from(&at, of.store())? {
            on_it.borrowers.push(at.0);
        }
    }
    Ok(on_it)
}

/// A lock at the tip of a branch of a project, by every commit its text names:
/// one that doesn't parse pins as well.
#[derive(Debug, Clone)]
pub struct LiveLock {
    pub label: String,
    pub at: RefAt,
    pub names: BTreeSet<CommitId>,
}

/// Those of `of` and of each project that has a member of it.
pub fn live_locks(primary: &RootAt, of: &ProjectName) -> anyhow::Result<Vec<LiveLock>> {
    let vcs = project_vcs();
    let mut locks = Vec::new();
    let sharing = projects_sharing(&primary.0, &primary.0, of);
    let mut projects = projects_of(&primary.0)?;
    projects.retain(|project| sharing.contains(project));
    for project in projects {
        let dir = CheckoutAt(workspace::project_dir(&primary.0, &project));
        let store = match vcs.untouched().checkout_state(&dir, None)?.0.stands {
            Stands::HomeOf { store } | Stands::Linked { store } => store,
            Stands::NoRepository => continue,
            _ => {
                return Err(crate::untokened!(
                    EnvironmentPassthrough,
                    "the repository of {project} doesn't stand at {dir}"
                ))
            }
        };
        let branches = Holders::read(vcs.as_ref(), &store)?.branches();
        let tips: Vec<CommitId> = branches.iter().map(|(_, _, tip)| tip.clone()).collect();
        let locks_there = vcs.untouched().texts_at(&store, &tips, LockFile::FILE_NAME);
        let texts =
            locks_there.with_context(|| format!("failed to read the locks of {project}"))?;
        for ((at, label, _), text) in branches.into_iter().zip(texts) {
            let text = String::from_utf8_lossy(&text.unwrap_or_default()).into_owned();
            let words = text.split(|c: char| !c.is_ascii_alphanumeric());
            locks.push(LiveLock {
                label: format!("{project} {label}"),
                at,
                names: words
                    .filter_map(|word| CommitId::parse(word).ok())
                    .collect(),
            });
        }
    }
    Ok(locks)
}

/// What stands on the ref `at` of the store `of` was read from, once everything
/// in `beside` is gone too. `records` are those of the project whose repository
/// it is, `None` for a member's. `locks` are asked for only where a commit goes
/// that one could pin.
pub fn on_ref<'l>(
    of: &Holders,
    at: &RefAt,
    beside: &BTreeSet<Thing>,
    locks: &dyn Fn() -> anyhow::Result<&'l [LiveLock]>,
    records: Option<&View>,
) -> anyhow::Result<OnRef> {
    let this = Thing::Ref(at.clone());
    let going = |lock: &RefAt| {
        let mut refs = beside.iter().chain([&this]);
        refs.any(|thing| takes_the_ref(thing, lock))
    };
    let only_here = of.commits_only_here(&this, beside)?;
    let locks = match only_here.is_empty() {
        true => &[],
        false => locks()?,
    };
    let pinned = locks
        .iter()
        .filter(|lock| !going(&lock.at))
        .flat_map(|lock| {
            let pins = lock.names.intersection(&only_here);
            pins.map(|commit| (lock.label.clone(), commit.clone()))
        });
    let mut on_it = OnRef {
        beside: beside.clone(),
        pinned_by: pinned.collect(),
        ..OnRef::default()
    };
    on_it.beside.remove(&this);
    if let RefAt::Branch(branch) = at {
        on_it.checkouts = of.checkouts_on(&branch.branch)?;
        on_it.bisecting = of.bisecting(&branch.branch)?;
        if let Some(records) = records {
            on_it.landing_into_it = landing_into(of, records, branch.branch.as_str())?;
        }
    }
    Ok(on_it)
}

/// The branches whose record names `target`, of those that still stand here or
/// at a remote.
fn landing_into(
    of: &Holders,
    records: &View,
    target: &str,
) -> anyhow::Result<Vec<crate::vcs::RawRefName>> {
    let standing: BTreeSet<_> = of
        .branches()
        .iter()
        .filter_map(|(at, _, _)| at.branch().cloned())
        .collect();
    let mut landing = Vec::new();
    for name in records.names() {
        let Ok(branch) = BranchName::parse(project_vcs().as_ref(), name) else {
            return Err(crate::untokened!(
                EnvironmentPassthrough,
                "a record is of {name}, which names no branch"
            ));
        };
        let record = match records.entry(&branch) {
            Some(Entry::Value(record)) => vec![record],
            Some(Entry::Conflict(first, second)) => vec![first, second],
            Some(Entry::Unreadable(why)) => {
                return Err(crate::untokened!(
                    EnvironmentPassthrough,
                    "the record of {name} doesn't read: {why}"
                ))
            }
            None => Vec::new(),
        };
        let name = crate::vcs::RawRefName::new(name);
        let mut targets = record.iter().filter_map(|record| record.target());
        if targets.any(|into| into.as_str() == target) && standing.contains(&name) {
            landing.push(name);
        }
    }
    Ok(landing)
}

/// The checkouts below `root` that none of `listed` names and that are linked
/// to a clone of the weave whose primary is `primary`, each with its store. Any
/// other repository there, and one that doesn't read, is none of the weave's.
pub fn checkouts_beside(
    vcs: &dyn Vcs,
    root: &RootAt,
    primary: &RootAt,
    listed: &[&Manifest],
) -> anyhow::Result<Vec<(PathBuf, StoreAt)>> {
    let of_a_list = |place: &RepoPath| listed.iter().any(|listed| listed.contains_repo(place));
    let mut found = Vec::new();
    for place in workspace::scan_member_depth_repos(&root.0) {
        let at = CheckoutAt(root.0.join(place.as_path()));
        if of_a_list(&place) {
            continue;
        }
        let state = vcs.untouched().checkout_state(&at, None);
        let Ok(Stands::Linked { store }) = state.map(|(state, _)| state.stands) else {
            continue;
        };
        let mut clones = workspace::scan_member_depth_repos(&primary.0);
        clones.extend(listed.iter().flat_map(|l| l.iter_repo_paths()).cloned());
        for clone in clones {
            let of = store_at(vcs, &primary.0.join(clone.as_path())).ok();
            if of
                .flatten()
                .is_some_and(|of| is_same_place(&of.0, &store.0))
            {
                found.push((place.as_path().to_path_buf(), store));
                break;
            }
        }
    }
    Ok(found)
}

/// What stands at the root of the workweave `root` of `project`, whose weave
/// has its primary at `primary`: a member's or the project's own folder is
/// rwv's here, and told as the checkout it is.
pub fn root_entries(
    root: &RootAt,
    project: &ProjectName,
    primary: &RootAt,
) -> anyhow::Result<RootEntries> {
    let manifest_at = |root: &Path| {
        let dir = workspace::project_dir(root, project);
        Manifest::from_path(&dir.join(Manifest::FILE_NAME))
    };
    let mut manifests = vec![manifest_at(&primary.0)?];
    if workspace::project_dir(&root.0, project).try_exists()? {
        manifests.push(manifest_at(&root.0)?);
    }
    let manifests: Vec<&Manifest> = manifests.iter().collect();
    let marker = WorkweaveMarker::read(&root.0)?
        .with_context(|| format!("{root} carries no marker of a workweave"))?;
    let source = marker.parent().as_path();
    let beside = checkouts_beside(project_vcs().as_ref(), root, primary, &manifests)?;
    let beside: Vec<PathBuf> = beside.into_iter().map(|(place, _)| place).collect();
    let source = Some(source);
    // Where the notes don't read, more is asked about, and nothing less.
    let noted = crate::owned_state::own_texts(&workspace::project_dir(&root.0, project));
    let copied = noted.map(|own| own.copies).unwrap_or_default();
    let stands = crate::workweave::what_stands_at_root(
        &root.0, project, &manifests, &beside, source, &copied,
    )?;
    let entries = stands.into_iter().map(|at| (at.name, at.entry));
    Ok(RootEntries(entries.collect()))
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::change::{BranchAt, RemoteBranchAt, StoreAt};
    use super::super::facts::RootEntry;
    use super::super::on_disk::*;
    use super::*;
    use crate::git::git_vcs;
    use crate::manifest::WorkweaveName;
    use crate::symlink::{create, LinkTarget};
    use crate::vcs::{RawRefName, RemoteHandle};

    pub(in crate::whose) const LIB: &str = "github/acme/lib";

    /// A primary with the project `app`, which lists [`LIB`], and its workweave
    /// `feat`.
    pub(in crate::whose) struct Two {
        root: tempfile::TempDir,
    }

    impl Two {
        pub(in crate::whose) fn new() -> Self {
            let root = crate::tempdir().unwrap();
            let two = Self { root };
            std::fs::create_dir_all(two.lib()).unwrap();
            git(&two.lib(), &["init", "-q", "--initial-branch=main"]);
            commit(&two.lib(), "a", "a\n");
            two.project("app", &listing(LIB, ""));
            let feat = two.feat();
            for (of, at) in [
                (two.lib(), LIB),
                (two.primary().join("projects/app"), "projects/app"),
            ] {
                let at = feat.join(at);
                let add = ["worktree", "add", "-q", "-b", "app--feat"];
                git(&of, &[&add[..], &[at.to_str().unwrap()]].concat());
            }
            mark(&feat, &two.primary());
            two
        }

        pub(in crate::whose) fn primary(&self) -> PathBuf {
            self.root.path().join("weave")
        }

        pub(in crate::whose) fn feat(&self) -> PathBuf {
            self.root.path().join("app--feat")
        }

        pub(in crate::whose) fn lib(&self) -> PathBuf {
            self.primary().join(LIB)
        }

        fn project(&self, name: &str, manifest: &str) {
            let dir = self.primary().join("projects").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            git(&dir, &["init", "-q", "--initial-branch=main"]);
            commit(&dir, "rwv.toml", manifest);
        }

        pub(in crate::whose) fn at_primary(&self) -> RootAt {
            RootAt(self.primary())
        }

        fn holders(&self, clone: &Path) -> Holders {
            let store = StoreAt(clone.join(".git"));
            Holders::read(git_vcs().as_ref(), &store).unwrap()
        }

        fn on_lib(&self) -> anyhow::Result<OnStore> {
            on_store(
                git_vcs().as_ref(),
                &self.holders(&self.lib()),
                &CheckoutAt(self.lib()),
                &self.at_primary(),
                Some(&app()),
            )
        }
    }

    pub(in crate::whose) fn app() -> ProjectName {
        ProjectName::new("app").unwrap()
    }

    pub(in crate::whose) fn listing(member: &str, rest: &str) -> String {
        format!(
            "[repositories.\"{member}\"]\ntype = \"git\"\n\
             url = \"https://example.invalid/lib\"\nbranch = \"main\"\nrole = \"owned\"\n{rest}"
        )
    }

    pub(in crate::whose) fn mark(workweave: &Path, primary: &Path) {
        let name = WorkweaveName::new("feat").unwrap();
        let marker = WorkweaveMarker::new(primary, app(), name, primary);
        marker.write(workweave).unwrap();
    }

    fn link(at: &Path, to: &Path) {
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        create(to, at, LinkTarget::on_disk(to)).unwrap();
    }

    fn real(path: PathBuf) -> PathBuf {
        CanonicalPath::of(&path).into_path_buf()
    }

    fn branch(clone: &Path, name: &str) -> RefAt {
        RefAt::Branch(BranchAt {
            store: StoreAt(clone.join(".git")),
            branch: RawRefName::new(name),
        })
    }

    #[test]
    fn a_place_behind_a_link_says_which_workspace_has_it() {
        let two = Two::new();
        let (primary, feat) = (two.primary(), two.feat());
        let elsewhere = two.root.path().join("disk/lib");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let other = two.root.path().join("other");
        write(&other, "projects/app/rwv.toml", "");
        let others = two.root.path().join("others--feat");
        write(&others, "projects/app/rwv.toml", "");
        mark(&others, &other);
        let through = |to: &Path, whose| Leads::ThroughLink {
            to: real(to.to_path_buf()),
            whose,
        };
        let at = |place: &str| leads(&Folder(feat.join(place)), &RootAt(feat.clone()));

        assert_eq!(at(LIB).unwrap(), Leads::WhereItStands);
        for (name, to, whose) in [
            ("disk", elsewhere, PlaceOf::NobodyElse),
            ("primary", two.lib(), PlaceOf::ThePrimary),
            (
                "other",
                other.clone(),
                PlaceOf::OtherWeave(real(other.clone())),
            ),
            (
                "others",
                others.join("projects"),
                PlaceOf::OtherWeave(real(others.clone())),
            ),
        ] {
            let place = match name {
                "other" => to.join("projects"),
                _ => to.clone(),
            };
            link(&feat.join("links").join(name), &place);
            assert_eq!(
                at(&format!("links/{name}")).unwrap(),
                through(&place, whose),
                "{name}"
            );
            let below = through(
                &place.join("x"),
                match at(&format!("links/{name}")).unwrap() {
                    Leads::ThroughLink { whose, .. } => whose,
                    Leads::WhereItStands => unreachable!(),
                },
            );
            assert_eq!(at(&format!("links/{name}/x")).unwrap(), below);
        }
        link(&primary.join("links/feat"), &feat.join(LIB));
        let from_primary = leads(&Folder(primary.join("links/feat")), &RootAt(primary));
        let workweave = PlaceOf::Workweave(real(feat.clone()));
        assert_eq!(from_primary.unwrap(), through(&feat.join(LIB), workweave));
        leads(&Folder(two.lib()), &RootAt(feat.clone())).unwrap_err();

        std::fs::write(WorkweaveMarker::path_in(&others).to_string(), "{").unwrap();
        at("links/others").unwrap_err();
    }

    #[test]
    fn checkouts_borrowers_and_other_projects_stand_on_a_clone() {
        let two = Two::new();
        let checkouts = vec![CheckoutAt(real(two.feat().join(LIB)))];
        let alone = OnStore {
            checkouts,
            ..OnStore::default()
        };
        assert_eq!(two.on_lib().unwrap(), alone);

        let borrow = |from: &str, to: &str| {
            let (from, to) = (two.primary().join(from), two.primary().join(to));
            let (from, to) = (from.to_str().unwrap(), to.to_str().unwrap());
            git(two.root.path(), &["clone", "-q", "--shared", from, to]);
        };
        borrow(LIB, "github/acme/fork");
        borrow("github/acme/fork", "github/acme/second");
        two.project("fork", &listing("github/acme/fork", ""));
        two.project("second", &listing("github/acme/second", ""));
        two.project("also", &listing(LIB, ""));
        two.project("broken", "[repositories\n");
        let project = |name: &str| ProjectName::new(name).unwrap();
        let told = OnStore {
            borrowers: vec![
                two.primary().join("github/acme/fork"),
                two.primary().join("github/acme/second"),
            ],
            projects: vec![
                ListedBy::Project(project("also")),
                ListedBy::MayBe(project("broken")),
            ],
            ..alone
        };
        assert_eq!(two.on_lib().unwrap(), told);

        let alternates = ".git/objects/info/alternates";
        write(
            &two.primary().join("github/acme/fork"),
            alternates,
            "\"a\\n\"\n",
        );
        two.on_lib().unwrap_err();
    }

    #[cfg(unix)]
    #[test]
    fn projects_nobody_can_list_are_not_no_projects() {
        let two = Two::new();
        let _closed = Closed::new(two.primary().join("projects"));
        two.on_lib().unwrap_err();
        live_locks(&two.at_primary(), &app()).unwrap_err();
    }

    /// Record each branch of the project `app` as landing into another.
    pub(in crate::whose) fn record(two: &Two, records: &[(&str, &str)]) {
        let app = two.primary().join("projects/app");
        git(&app, &["switch", "-q", "--orphan", "rwv-records"]);
        for (branch, record) in records {
            commit(&app, &crate::records::entry_path(branch), record);
        }
        git(&app, &["switch", "-q", "main"]);
    }

    pub(in crate::whose) fn onto(target: &str) -> String {
        format!("mode = \"feature\"\ntarget = \"{target}\"\nas = \"declared\"\n")
    }

    fn on(two: &Two, at: &RefAt, clone: &Path, beside: &[Thing]) -> anyhow::Result<OnRef> {
        let vcs = git_vcs();
        let views = crate::views::Views::new();
        let project = two.primary().join("projects/app");
        let records = crate::records::Store::open(vcs.as_ref(), &views, &project)?.view()?;
        let locks = live_locks(&two.at_primary(), &app())?;
        on_ref(
            &two.holders(clone),
            at,
            &beside.iter().cloned().collect(),
            &|| Ok(&locks),
            (clone == project).then_some(&records),
        )
    }

    #[test]
    fn branches_that_land_into_one_and_checkouts_on_it_stand_on_it() {
        let two = Two::new();
        let project = two.primary().join("projects/app");
        git(&project, &["branch", "child"]);
        let copy = ["update-ref", "refs/remotes/origin/theirs", "main"];
        git(&project, &copy);
        git(&project, &["config", "remote.origin.url", "x"]);
        record(
            &two,
            &[
                ("child", &onto("app--feat")),
                ("theirs", &onto("app--feat")),
                ("long-gone", &onto("app--feat")),
                ("app--feat", &onto("main")),
            ],
        );
        let feat = branch(&project, "app--feat");
        let on_it = on(&two, &feat, &project, &[]).unwrap();
        let names = ["child", "theirs"].map(RawRefName::new);
        assert_eq!(on_it.landing_into_it, names);
        assert_eq!(
            on_it.checkouts,
            [CheckoutAt(real(two.feat().join("projects/app")))]
        );
        let child = on(&two, &branch(&project, "child"), &project, &[]).unwrap();
        assert_eq!(child, OnRef::default());

        record_unreadable(&two);
        on(&two, &feat, &project, &[]).unwrap_err();
    }

    fn record_unreadable(two: &Two) {
        let app = two.primary().join("projects/app");
        git(&app, &["switch", "-q", "rwv-records"]);
        commit(&app, "child", "mode = 1\n");
        git(&app, &["switch", "-q", "main"]);
    }

    #[test]
    fn a_rebase_that_takes_a_branch_along_stands_on_it() {
        let two = Two::new();
        let (lib, feat) = (two.lib(), two.feat().join(LIB));
        commit(&lib, "a", "theirs\n");
        commit(&feat, "a", "ours\n");
        git(&feat, &["branch", "below"]);
        commit(&feat, "b", "more\n");
        let rebase = [
            "-c",
            "rebase.backend=merge",
            "rebase",
            "--update-refs",
            "main",
        ];
        assert!(!try_git(&feat, &rebase).status.success());
        let below = on(&two, &branch(&lib, "below"), &lib, &[]).unwrap();
        assert_eq!(below.checkouts, [CheckoutAt(real(feat))]);
    }

    #[test]
    fn a_live_lock_pins_what_only_the_branch_holds_whether_it_parses_or_not() {
        let two = Two::new();
        let (lib, feat) = (two.lib(), two.feat());
        let project = feat.join("projects/app");
        let first = commit(&feat.join(LIB), "a", "one\n");
        let second = commit(&feat.join(LIB), "a", "two\n");
        let shared = git(&lib, &["rev-parse", "main"]);
        commit(&project, "rwv.lock", &format!("{{\"pin\": \"{second}\"}}"));
        let old = format!("<<<<<<< ours\nversion: {first}\n=======\nversion: {shared}\n");
        let primary = two.primary().join("projects/app");
        commit(&primary, "rwv.lock", &old);
        let at = branch(&lib, "app--feat");
        let pins = |beside: &[Thing]| {
            let mut pins = on(&two, &at, &lib, beside).unwrap().pinned_by;
            pins.sort();
            pins
        };
        let by_main = ("app main".to_owned(), first);
        let by_feat = ("app app--feat".to_owned(), second);
        assert_eq!(pins(&[]), [by_feat, by_main.clone()]);
        let with_its_lock = [Thing::Ref(branch(&primary, "app--feat"))];
        assert_eq!(pins(&with_its_lock), [by_main]);
        git(&lib, &["branch", "holds-it-too", "app--feat"]);
        assert_eq!(pins(&with_its_lock), []);
    }

    #[test]
    fn a_remotes_copy_pins_as_a_branch_does() {
        let two = Two::new();
        let lib = two.lib();
        let project = two.primary().join("projects/app");
        let pushed = commit(&two.feat().join(LIB), "a", "one\n");
        commit(&project, "rwv.lock", pushed.as_str());
        git(&project, &["config", "remote.origin.url", "x"]);
        git(
            &project,
            &["update-ref", "refs/remotes/origin/main", "main"],
        );
        git(&project, &["reset", "-q", "--hard", "main~1"]);
        let of_copy = RefAt::RemoteCopy(RemoteBranchAt {
            store: StoreAt(project.join(".git")),
            remote: RemoteHandle::new("origin"),
            branch: RawRefName::new("main"),
        });
        let locks = live_locks(&two.at_primary(), &app()).unwrap();
        let naming: Vec<&LiveLock> = locks.iter().filter(|l| !l.names.is_empty()).collect();
        assert_eq!(naming.len(), 1);
        assert_eq!(
            (&naming[0].at, naming[0].label.as_str()),
            (&of_copy, "app origin/main")
        );
        let on_it = on(&two, &branch(&lib, "app--feat"), &lib, &[]).unwrap();
        assert_eq!(on_it.pinned_by, [("app origin/main".to_owned(), pushed)]);
        let RefAt::RemoteCopy(at_remote) = of_copy else {
            unreachable!("it was made one above");
        };
        let with_it = [Thing::RemoteBranch(at_remote)];
        let on_it = on(&two, &branch(&lib, "app--feat"), &lib, &with_it).unwrap();
        assert_eq!(on_it.pinned_by, []);
    }

    #[test]
    fn a_branch_that_goes_at_a_remote_holds_no_commit_by_its_copy() {
        let two = Two::new();
        let (lib, feat) = (two.lib(), two.feat());
        let pushed = commit(&feat.join(LIB), "a", "one\n");
        commit(&feat.join("projects/app"), "rwv.lock", pushed.as_str());
        git(&lib, &["config", "remote.origin.url", "x"]);
        git(
            &lib,
            &["update-ref", "refs/remotes/origin/feat", pushed.as_str()],
        );
        let at_remote = Thing::RemoteBranch(RemoteBranchAt {
            store: StoreAt(lib.join(".git")),
            remote: RemoteHandle::new("origin"),
            branch: RawRefName::new("feat"),
        });
        let pins = |beside: &[Thing]| {
            let on_it = on(&two, &branch(&lib, "app--feat"), &lib, beside);
            on_it.unwrap().pinned_by
        };
        assert_eq!(pins(&[]), []);
        assert_eq!(pins(&[at_remote]), [("app app--feat".to_owned(), pushed)]);
    }

    #[test]
    fn a_project_with_no_member_in_common_has_no_lock_that_counts() {
        let two = Two::new();
        two.project("shares", &listing(LIB, ""));
        two.project("solo", &listing("github/acme/solo", ""));
        for name in ["shares", "solo"] {
            let dir = two.primary().join("projects").join(name);
            commit(&dir, "rwv.lock", "{}\n");
        }
        let solo = two.primary().join("projects/solo/.git");
        std::fs::remove_dir_all(solo.join("objects")).unwrap();
        let locks = live_locks(&two.at_primary(), &app()).unwrap();
        let labels: BTreeSet<&str> = locks.iter().map(|lock| lock.label.as_str()).collect();
        assert_eq!(
            labels,
            BTreeSet::from(["app main", "app app--feat", "shares main"])
        );
    }

    fn at_root(two: &Two) -> anyhow::Result<RootEntries> {
        root_entries(&RootAt(two.feat()), &app(), &two.at_primary())
    }

    #[cfg(unix)]
    #[test]
    fn a_root_or_a_place_in_it_that_does_not_read_is_told_with_its_path() {
        let two = Two::new();
        let feat = two.feat();
        write(&feat, "todo", "todo\n");
        let above_a_member = feat.join("github/acme");
        let nobody_lists = |dir: &Path| (dir.to_owned(), 0o311, dir.to_owned());
        let cases = [
            nobody_lists(&feat),
            nobody_lists(&above_a_member),
            (feat.clone(), 0o644, feat.join("")),
        ];
        let manifest = Manifest::from_toml_str(&listing(LIB, "")).unwrap();
        let at_root = || {
            let source = two.primary();
            crate::workweave::what_stands_at_root(
                &feat,
                &app(),
                &[&manifest],
                &[],
                Some(&source),
                &BTreeMap::new(),
            )
        };
        let undeclared = |at: &crate::workweave::AtRoot| at.entry == RootEntry::Undeclared;
        assert!(at_root().unwrap().iter().any(undeclared));
        for (dir, mode, named) in cases {
            let _closed = Closed::to(dir, mode);
            let Err(why) = at_root() else {
                panic!("{} was read", named.display())
            };
            let why = format!("{why:#}");
            assert!(why.contains(named.to_str().unwrap()), "{why}");
            assert!(why.contains("Permission denied"), "{why}");
        }
    }

    #[test]
    fn each_entry_of_a_workweaves_root_is_told_by_what_declares_it() {
        let two = Two::new();
        let (primary, feat) = (two.primary(), two.feat());
        let declares = "[workweave]\nlink = [\"data\", \"cache\"]\ncopy = [\".env\", \"notes\"]\n\
                        disposable = [\"scratch\", \"out/tmp\"]\n[integrations.cargo-workspace]\nenabled = true\n";
        let project = primary.join("projects/app");
        write(&project, "rwv.toml", &listing(LIB, declares));
        write(&primary, ".env", "secret\n");
        write(&primary, "notes/a", "a\n");
        write(&primary, "data/x", "x\n");
        write(&primary, "cache/x", "x\n");
        write(&feat, ".env", "secret\n");
        write(&feat, "notes/a", "mine\n");
        link(&feat.join("data"), &primary.join("data"));
        let elsewhere = two.root.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        link(&feat.join("cache"), &elsewhere);
        link(&feat.join("mine"), &elsewhere);
        write(&feat, "scratch/log", "log\n");
        let package = "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n";
        write(&feat.join(LIB), "Cargo.toml", package);
        write(&feat, "target/debug/x", "x\n");
        write(&feat, "out/tmp/x", "x\n");
        write(&feat, "out/kept", "kept\n");
        write(&feat, "todo", "todo\n");
        write(&feat, ".DS_Store", "");
        std::fs::create_dir_all(feat.join("github/empty/deep")).unwrap();
        let expected = [
            (".DS_Store", RootEntry::Rwvs),
            (".env", RootEntry::CopyAsMade),
            (".rwv-workweave", RootEntry::Rwvs),
            (
                "cache",
                RootEntry::PersonsLink {
                    to: elsewhere.clone(),
                },
            ),
            (
                "data",
                RootEntry::LinkAsMade {
                    to: primary.join("data"),
                },
            ),
            (LIB, RootEntry::Rwvs),
            ("github/empty", RootEntry::Rwvs),
            ("mine", RootEntry::PersonsLink { to: elsewhere }),
            ("notes", RootEntry::CopyChanged),
            ("out/kept", RootEntry::Undeclared),
            ("out/tmp", RootEntry::Disposable),
            ("projects/app", RootEntry::Rwvs),
            ("scratch", RootEntry::Disposable),
            ("target", RootEntry::ToolOutput),
            ("todo", RootEntry::Undeclared),
        ];
        let expected = expected.map(|(name, entry)| (name.to_owned(), entry));
        assert_eq!(at_root(&two).unwrap().0, expected.into());
    }

    #[test]
    fn a_copy_is_told_by_the_note_of_it_and_without_one_by_its_original() {
        let two = Two::new();
        let (primary, feat) = (two.primary(), two.feat());
        let project = primary.join("projects/app");
        let declares = "[workweave]\ncopy = [\".env\"]\n";
        write(&project, "rwv.toml", &listing(LIB, declares));
        write(&primary, ".env", "changed since\n");
        write(&feat, ".env", "as copied\n");
        let told = || at_root(&two).unwrap().0.remove(".env").unwrap();
        assert_eq!(told(), RootEntry::CopyChanged);

        let (copied, _) = crate::workweave::digest_of_copy(&feat.join(".env")).unwrap();
        crate::owned_state::edit_own_texts(&feat.join("projects/app"), |own| {
            own.copies.insert(".env".to_owned(), copied);
        })
        .unwrap();
        assert_eq!(told(), RootEntry::CopyAsMade);
        write(&feat, ".env", "changed here\n");
        assert_eq!(told(), RootEntry::CopyChanged);
        write(&primary, ".env", "as copied\n");
        assert_eq!(told(), RootEntry::CopyChanged);
    }

    #[test]
    fn a_root_that_does_not_read_is_no_empty_one() {
        let two = Two::new();
        write(&two.feat(), "projects/app/rwv.toml", "[repositories\n");
        at_root(&two).unwrap_err();
        write(&two.feat(), "projects/app/rwv.toml", &listing(LIB, ""));
        at_root(&two).unwrap();
        std::fs::write(WorkweaveMarker::path_in(&two.feat()).to_string(), "{").unwrap();
        at_root(&two).unwrap_err();
        std::fs::remove_dir_all(two.feat()).unwrap();
        at_root(&two).unwrap_err();
    }

    #[test]
    fn reading_the_weave_leaves_each_file_as_it_was() {
        let two = Two::new();
        let project = two.primary().join("projects/app");
        record(&two, &[("app--feat", &onto("main"))]);
        commit(&project, "rwv.lock", "no lock\n");
        link(&two.feat().join("mine"), &two.lib());
        let before = everything_below(two.root.path());
        leads(&Folder(two.feat().join("mine")), &RootAt(two.feat())).unwrap();
        two.on_lib().unwrap();
        on(&two, &branch(&project, "main"), &project, &[]).unwrap();
        on(&two, &branch(&two.lib(), "main"), &two.lib(), &[]).unwrap();
        at_root(&two).unwrap();
        assert_eq!(everything_below(two.root.path()), before);
    }
}
