//! The plan with somebody made up to work out the commits, who answers as the test says.

use super::*;
use crate::manifest::{ProjectName, WorkweaveName};
use crate::vcs::{HeldWhy, VcsError};
use crate::workweave::{create_workweave, BranchChoice, CreateWorkweave, Placement};
use std::collections::BTreeMap;

#[test]
fn what_is_taken_up_is_in_nobodys_way_and_any_other_hold_is() {
    let held = |path: &str, why| Held {
        path: path.to_owned(),
        why,
    };
    let ours = held("f", HeldWhy::Unresolved);
    let edit = held("h", HeldWhy::EditedAndMoved);
    let taken_up = BTreeSet::from(["f".to_owned()]);
    assert_eq!(in_the_way(vec![ours.clone()], &taken_up), None);
    let said = "`h` has changes of yours that the new commits would overwrite. Commit or move \
                them, then sync again";
    let why = in_the_way(vec![ours, edit], &taken_up);
    assert_eq!(why.as_deref(), Some(said));
}

fn git(dir: &Path, args: &[&str]) -> String {
    let mut git = crate::git::git_command_in_test();
    let out = git.args(args).current_dir(dir).output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "git {args:?}: {said}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn writes(dir: &Path, file: &str, text: &str) {
    std::fs::write(dir.join(file), text).unwrap();
}

fn commits(dir: &Path, file: &str) -> CommitId {
    writes(dir, file, &format!("{file}\n"));
    git(dir, &["add", file]);
    git(dir, &["commit", "-q", "-m", file]);
    head(dir)
}

fn head(dir: &Path) -> CommitId {
    CommitId::parse(&git(dir, &["rev-parse", "HEAD"])).unwrap()
}

const PROJECT: &str = "projects/demo";
const REPOS: [&str; 4] = [
    "github/org/one",
    "github/org/three",
    "github/org/two",
    PROJECT,
];

/// A workweave with a commit of its own in each repo, beside newer work on main.
struct Seat {
    _tmp: tempfile::TempDir,
    main: PathBuf,
    root: PathBuf,
}

impl Seat {
    fn at_work() -> Self {
        Self::reading(None)
    }

    /// One that only reads the member `reader`, and main has it at a newer commit.
    fn reading(reader: Option<&str>) -> Self {
        let tmp = crate::tempdir().unwrap();
        let (main, root) = (tmp.path().join("ws"), tmp.path().join("seat"));
        let [members @ .., project] = REPOS;
        let mut toml = "history = \"linear\"\n".to_owned();
        for repo in REPOS {
            let dir = main.join(repo);
            std::fs::create_dir_all(&dir).unwrap();
            git(&dir, &["init", "-q", "-b", "main"]);
        }
        let mut lock = BTreeMap::new();
        for member in members {
            let role = match reader == Some(member) {
                true => "dependency",
                false => "owned",
            };
            let url = format!("https://example.invalid/{member}.git");
            toml += &format!(
                "\n[repositories.\"{member}\"]\ntype = \"git\"\nurl = \"{url}\"\nbranch = \
                 \"main\"\nrole = \"{role}\"\n"
            );
            let version = commits(&main.join(member), "first");
            let entry = serde_json::json!({"type": "git", "url": url, "version": version});
            lock.insert(member, entry);
        }
        let project = main.join(project);
        let rendered = |lock: &BTreeMap<&str, serde_json::Value>| {
            crate::lock::render(&serde_json::json!({ "repositories": lock })).unwrap()
        };
        for (dir, file, text) in [
            (&main, ".rwv-active", "demo\n"),
            (&project, "rwv.toml", &toml),
            (&project, "rwv.lock", &rendered(&lock)),
        ] {
            writes(dir, file, text);
        }
        git(&project, &["add", "."]);
        git(&project, &["commit", "-q", "-m", "first"]);
        let name = ProjectName::new("demo").unwrap();
        let (vcs, views) = (project_vcs(), Views::new());
        crate::branch::record_trunk(&*vcs, &views, &name, &project).unwrap();
        create_workweave(CreateWorkweave {
            primary_root: &main,
            source_root: &main,
            project: &name,
            name: &WorkweaveName::new("w").unwrap(),
            branch: BranchChoice::Minted,
            spelling: None,
            at: None,
            entries: Vec::new(),
            placement: &Placement::Dir(root.clone()),
            activation: crate::activate::ActivateOptions::default(),
        })
        .unwrap();
        let seat = Self {
            _tmp: tmp,
            main,
            root,
        };
        for repo in REPOS {
            if reader != Some(repo) {
                commits(&seat.root.join(repo), "own");
            }
            let theirs = commits(&seat.main.join(repo), "theirs");
            if reader == Some(repo) {
                lock.get_mut(repo).unwrap()["version"] = theirs.as_str().into();
                writes(&project, "rwv.lock", &rendered(&lock));
                git(&project, &["commit", "-q", "-a", "-m", "relock"]);
            }
        }
        seat
    }

    fn seen(&self) -> Box<Seen> {
        let ctx = WorkspaceContext::resolve_invocation(&self.root, None).unwrap();
        let vcs = project_vcs();
        let points = Points::default();
        let writer = writer(ctx.weave_root(), &*vcs, &points);
        let (by, asked) = (MadeUp::default(), Asked::default());
        let looked = look(&ctx, &plain(), &writer.snapshot(), &by, true, &asked);
        let Looked::Seen(seen) = looked.unwrap() else {
            panic!("nothing stops");
        };
        seen
    }

    /// What the plan has become of `member`.
    fn planned(&self, member: &str) -> Became {
        let mut members = self.seen().members.into_iter();
        let of_it = members.find(|(path, _)| path.as_str() == member);
        of_it.expect("the plan looks at it").1
    }

    /// Has the clone of `member` lack what its remote is to give.
    fn is_partial(&self, member: &str) {
        for (key, value) in [
            ("core.repositoryformatversion", "1"),
            ("extensions.partialclone", "origin"),
            ("remote.origin.promisor", "true"),
            ("remote.origin.partialclonefilter", "blob:none"),
        ] {
            git(&self.main.join(member), &["config", key, value]);
        }
    }

    fn is_sparse(&self, member: &str, files: &[&str]) {
        let set = ["sparse-checkout", "set", "--no-cone"];
        git(&self.root.join(member), &[&set, files].concat());
    }

    fn syncs(&self, by: &MadeUp) -> anyhow::Result<Ended> {
        let ctx = WorkspaceContext::resolve_invocation(&self.root, None).unwrap();
        run(&ctx, false, by)
    }

    fn head(&self, repo: &str) -> CommitId {
        head(&self.root.join(repo))
    }

    /// Every ref of each repo with its files, and what they have that isn't committed.
    fn stands(&self) -> Vec<String> {
        let of = |repo: &str| {
            let dir = self.root.join(repo);
            let refs = git(&dir, &["for-each-ref"]);
            [refs, git(&dir, &["status", "--porcelain", "--branch"])]
        };
        REPOS.iter().flat_map(|repo| of(repo)).collect()
    }

    fn pin(&self, member: &str) -> String {
        let lock = git(&self.root.join(PROJECT), &["show", "HEAD:rwv.lock"]);
        let lock: serde_json::Value = serde_json::from_str(&lock).unwrap();
        let pin = &lock["repositories"][member]["version"];
        pin.as_str().unwrap().to_owned()
    }
}

#[derive(Clone, Copy)]
enum Says {
    Stops,
    Cannot,
}

/// Puts a branch's own commit onto the target, but where it says otherwise.
#[derive(Default)]
struct MadeUp {
    says: BTreeMap<&'static str, Says>,
    signs: bool,
    /// What it was asked, in order.
    heard: RefCell<Vec<String>>,
}

impl MadeUp {
    fn that(says: &[(&'static str, Says)]) -> Self {
        Self {
            says: says.iter().copied().collect(),
            ..Self::default()
        }
    }
}

fn stop(asked: &AskedOf<'_>) -> WouldStop {
    WouldStop {
        commit: asked.tip.clone(),
        subject: "own".to_owned(),
        nth: 1,
        of: 1,
        paths: vec!["f".to_owned()],
        stood_on: asked.from.clone(),
    }
}

impl WorksOut for MadeUp {
    fn work_out(&self, asked: &AskedOf<'_>) -> anyhow::Result<Answer> {
        let label = asked.repo.label;
        match self.says.get(label) {
            Some(Says::Stops) => return Ok(Answer::Stops(stop(asked))),
            Some(Says::Cannot) => return Ok(Answer::Cannot("so says the test".to_owned())),
            None => {}
        }
        if let Some(signs) = asked.signs {
            (signs.says)(1);
            self.heard.borrow_mut().push(format!("sign {label}"));
        }
        let dir = asked.repo.dir;
        let [tip, onto] = [asked.tip, asked.onto].map(CommitId::as_str);
        let tree = git(dir, &["merge-tree", "--write-tree", onto, tip]);
        let anew = git(dir, &["commit-tree", &tree, "-p", onto, "-m", "own"]);
        let anew = CommitId::parse(&anew).unwrap();
        Ok(Answer::Came(Box::new(Came {
            tip: anew.clone(),
            became: vec![(asked.tip.clone(), Some(anew))],
            had: 0,
            holds: Vec::new(),
            otherwise: Otherwise::default(),
            not_in_the_way: BTreeSet::new(),
            leaves_out: false,
            asks: None,
        })))
    }

    fn signs(&self, repo: Repo<'_>) -> Result<bool, VcsError> {
        self.heard
            .borrow_mut()
            .push(format!("ready {}", repo.label));
        Ok(self.signs)
    }
}

#[test]
fn a_branch_that_came_is_moved_and_its_member_locked_there() {
    let seat = Seat::at_work();

    let ended = seat.syncs(&MadeUp::default()).unwrap();

    assert!(matches!(ended, Ended::Whole));
    for repo in REPOS {
        let dir = seat.root.join(repo);
        assert!(dir.join("own").exists() && dir.join("theirs").exists());
        git(&dir, &["merge-base", "--is-ancestor", "main", "HEAD"]);
        assert_eq!(git(&dir, &["status", "--porcelain"]), "", "{repo}");
        if repo != PROJECT {
            assert_eq!(seat.pin(repo), seat.head(repo).as_str(), "{repo}");
        }
    }
}

#[test]
fn every_repo_that_stops_is_named_the_project_last_and_nothing_moves() {
    let seat = Seat::at_work();
    let [one, _, two, project] = REPOS;
    let stopping = [one, two, project];
    let by = MadeUp::that(&stopping.map(|repo| (repo, Says::Stops)));
    let (stood, tips) = (seat.stands(), stopping.map(|repo| seat.head(repo)));

    let Ended::Stops(stops) = seat.syncs(&by).unwrap() else {
        panic!("nothing stopped");
    };

    let member = |path: &str| RepoKey::Member(RepoPath::new(path).unwrap());
    let (named, at): (Vec<_>, Vec<_>) = stops.into_iter().unzip();
    assert_eq!(named, [member(one), member(two), RepoKey::Project]);
    let at: Vec<_> = at.into_iter().map(|stop| stop.commit).collect();
    assert_eq!(at, tips);
    assert_eq!(seat.stands(), stood);
    assert_eq!(by.heard.take(), [""; 0], "no key is asked for");
}

#[test]
fn a_member_that_cannot_go_is_left_and_the_others_go() {
    let seat = Seat::at_work();
    let [one, three, two, _] = REPOS;
    let stood = seat.head(three);

    let ended = seat.syncs(&MadeUp::that(&[(three, Says::Cannot)]));

    let left = ended.err().expect("a repo is left");
    assert!(crate::exit_status::is_remainder(&left), "{left:#}");
    assert_eq!(seat.head(three), stood);
    for member in [one, two] {
        assert!(seat.root.join(member).join("theirs").exists(), "{member}");
    }
    for member in [one, three, two] {
        assert_eq!(seat.pin(member), seat.head(member).as_str(), "{member}");
    }
}

#[test]
fn each_repo_is_made_ready_to_sign_before_the_first_does_and_the_project_signs_last() {
    let seat = Seat::at_work();
    let by = MadeUp {
        signs: true,
        ..MadeUp::default()
    };

    seat.syncs(&by).unwrap();

    let [one, three, two, project] = REPOS;
    let ready = [project, one, three, two].map(|repo| format!("ready {repo}"));
    let sign = [one, three, two, project].map(|repo| format!("sign {repo}"));
    assert_eq!(by.heard.take(), [ready, sign].concat());
}

#[test]
fn a_reader_goes_in_the_plan_from_a_partial_clone_and_in_a_sparse_checkout_too() {
    let docs = REPOS[1];
    let whole = |_: &Seat| {};
    let partial = |seat: &Seat| seat.is_partial(docs);
    let sparse = |seat: &Seat| seat.is_sparse(docs, &["/first", "/theirs"]);
    let without_it = |seat: &Seat| seat.is_sparse(docs, &["/first"]);
    for (makes_it_so, has_it) in [
        (&whole as &dyn Fn(&Seat), true),
        (&partial, true),
        (&sparse, true),
        (&without_it, false),
    ] {
        let seat = Seat::reading(Some(docs));
        makes_it_so(&seat);
        assert!(matches!(seat.planned(docs), Became::Pinned(_)));

        let ended = seat.syncs(&MadeUp::default()).unwrap();

        assert!(matches!(ended, Ended::Whole));
        assert_eq!(seat.head(docs), head(&seat.main.join(docs)));
        assert_eq!(seat.pin(docs), seat.head(docs).as_str());
        let dir = seat.root.join(docs);
        assert_eq!(dir.join("theirs").exists(), has_it);
        assert_eq!(git(&dir, &["status", "--porcelain"]), "");
    }
}

#[test]
fn a_reader_whose_clone_lacks_a_text_gets_it_first_and_is_left_where_it_does_not_come() {
    let [one, docs, two, _] = REPOS;
    for comes in [true, false] {
        let seat = Seat::reading(Some(docs));
        seat.is_partial(docs);
        let (clone, stood) = (seat.main.join(docs), seat.head(docs));
        let whole = seat.main.with_file_name("whole");
        let to = whole.to_str().unwrap();
        git(&clone, &["clone", "-q", "--mirror", ".", to]);
        git(&whole, &["config", "uploadpack.allowFilter", "true"]);
        git(&whole, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
        let text = git(&clone, &["rev-parse", "main:theirs"]);
        let (folder, name) = text.split_at(2);
        let text = clone.join(".git/objects").join(folder).join(name);
        std::fs::remove_file(text).unwrap();
        let url = if comes { to } else { "/nowhere" };
        git(&clone, &["config", "remote.origin.url", url]);
        assert!(matches!(seat.planned(docs), Became::Pinned(_)));

        let went = seat.syncs(&MadeUp::default());

        match went {
            Ok(Ended::Whole) => assert!(comes),
            Ok(_) => panic!("it stops"),
            Err(left) => {
                assert!(!comes, "{left:#}");
                assert!(crate::exit_status::is_remainder(&left), "{left:#}");
            }
        }
        assert_eq!(seat.head(docs) == stood, !comes);
        assert_eq!(seat.root.join(docs).join("theirs").exists(), comes);
        for member in [one, two] {
            assert!(seat.root.join(member).join("theirs").exists(), "{member}");
        }
    }
}

#[test]
fn a_submodule_comes_along_but_where_its_member_does_not_recurse() {
    let [one, docs, two, project] = REPOS;
    let seat = Seat::reading(Some(docs));
    let project = seat.main.join(project);
    let sub = seat.main.with_file_name("sub");
    std::fs::create_dir(&sub).unwrap();
    git(&sub, &["init", "-q", "-b", "main"]);
    let [then, now] = ["then", "now"].map(|file| commits(&sub, file));
    let records = |commit: &CommitId| {
        for member in [one, docs, two] {
            let dir = seat.main.join(member);
            let url = sub.to_str().unwrap().replace('\\', "/");
            let section = format!("[submodule \"sub\"]\n\tpath = sub\n\turl = {url}\n");
            writes(&dir, ".gitmodules", &section);
            git(&dir, &["add", ".gitmodules"]);
            let link = format!("160000,{commit},sub");
            git(&dir, &["update-index", "--add", "--cacheinfo", &link]);
            git(&dir, &["commit", "-q", "-m", "records"]);
        }
        let lock = git(&project, &["show", "HEAD:rwv.lock"]);
        let mut lock: serde_json::Value = serde_json::from_str(&lock).unwrap();
        // The others have work of their own in the seat, so their pins are the seat's.
        lock["repositories"][docs]["version"] = head(&seat.main.join(docs)).as_str().into();
        let lock = crate::lock::render(&lock).unwrap();
        writes(&project, "rwv.lock", &lock);
        git(&project, &["commit", "-q", "-a", "-m", "relock"]);
    };
    let toml = std::fs::read_to_string(project.join("rwv.toml")).unwrap();
    let skips = [one, docs].iter().fold(toml, |toml, member| {
        let table = format!("[repositories.\"{member}\"]\n");
        toml.replace(&table, &format!("{table}recurse-submodules = false\n"))
    });
    writes(&project, "rwv.toml", &skips);
    records(&then);
    let left = seat.syncs(&MadeUp::default()).err();
    let left = left.expect("nobody has filled the one that comes along");
    assert!(crate::exit_status::is_remainder(&left), "{left:#}");
    for member in [one, docs, two] {
        let file = ["-c", "protocol.file.allow=always"];
        let fill = ["submodule", "-q", "update", "--init"];
        git(&seat.root.join(member), &[&file[..], &fill].concat());
    }
    records(&now);

    let ended = seat.syncs(&MadeUp::default()).unwrap();

    assert!(matches!(ended, Ended::Whole));
    for (member, at) in [(one, &then), (docs, &then), (two, &now)] {
        let dir = seat.root.join(member);
        let link = git(&dir, &["rev-parse", "HEAD:sub"]);
        assert_eq!(link, now.as_str(), "{member}");
        assert_eq!(head(&dir.join("sub")), *at, "{member}");
    }
}

#[test]
fn a_gone_folder_whose_record_somebody_locked_is_left_to_the_aligning_and_the_others_go() {
    let seat = Seat::at_work();
    let [one, three, two, _] = REPOS;
    let (clone, dir) = (seat.main.join(one), seat.root.join(one));
    let branch = git(&dir, &["symbolic-ref", "HEAD"]);
    git(&dir, &["worktree", "lock", "--reason", "mine", "."]);
    std::fs::remove_dir_all(&dir).unwrap();
    let stood = || {
        let record = git(&clone, &["worktree", "list", "--porcelain"]);
        assert!(record.contains("locked mine"), "{record}");
        git(&clone, &["rev-parse", &branch])
    };
    let tip = stood();
    let seen = seat.seen();
    let is_it = |member: &RepoPath| member.as_str() == one;
    assert!(seen.to_align.iter().any(is_it) && !seen.members.iter().any(|(it, _)| is_it(it)));

    let ended = seat.syncs(&MadeUp::default());

    let left = ended.err().expect("a repo is left");
    assert!(crate::exit_status::is_remainder(&left), "{left:#}");
    assert_eq!(stood(), tip);
    for member in [three, two] {
        assert!(seat.root.join(member).join("theirs").exists(), "{member}");
    }
}
