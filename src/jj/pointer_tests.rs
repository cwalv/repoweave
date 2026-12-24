use super::engine::Session;
use super::moved_elsewhere_tests::{
    git,
    jj_command::{commit_at, jj_workspace},
};
use super::sparse_tests::jj_status;
use super::JjVcs;
use crate::op_state::OpId;
use crate::vcs::{
    CommitId, Conclude, ConflictKind, DerivedContentPolicy, Integrated, Integration, MergeOrder,
    RecordKey, Vcs as _,
};
use jj_lib::backend::TreeValue;
use jj_lib::merge::Merge;
use jj_lib::object_id::ObjectId as _;
use jj_lib::repo_path::RepoPath;
use pollster::FutureExt as _;
use std::path::{Path, PathBuf};

/// A checkout on `topic` with a submodule at `sub`, which `main` and `topic`
/// each moved to a commit of its own.
struct Moved {
    _root: tempfile::TempDir,
    dir: PathBuf,
    main: String,
    topic: String,
}

fn point(dir: &Path, at: &str) {
    let entry = format!("160000,{at},sub");
    git(dir, &["update-index", "--add", "--cacheinfo", &entry]);
}

impl Moved {
    fn new(checked_out: bool) -> Self {
        let root = crate::tempdir().unwrap();
        let dir = crate::path_spelling::resolve(root.path())
            .unwrap()
            .join("r");
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        git(&sub, &["init", "-q", "-b", "main"]);
        std::fs::write(sub.join("in"), "in\n").unwrap();
        git(&sub, &["add", "in"]);
        let [base, main, topic] = ["base", "main", "topic"].map(|on| {
            git(&sub, &["commit", "-q", "--allow-empty", "-m", on]);
            git(&sub, &["rev-parse", "HEAD"])
        });
        std::fs::write(dir.join("f"), "f\n").unwrap();
        git(&dir, &["add", "f"]);
        point(&dir, &base);
        git(&dir, &["commit", "-q", "-m", "base"]);
        git(&dir, &["switch", "-q", "-c", "topic"]);
        point(&dir, &topic);
        std::fs::write(dir.join("t"), "t\n").unwrap();
        git(&dir, &["add", "t"]);
        git(&dir, &["commit", "-q", "-m", "topic moves sub"]);
        git(&dir, &["switch", "-q", "main"]);
        point(&dir, &main);
        git(&dir, &["commit", "-q", "-m", "main moves sub"]);
        git(&dir, &["switch", "-q", "topic"]);
        if !checked_out {
            std::fs::remove_dir_all(&sub).unwrap();
            std::fs::create_dir(&sub).unwrap();
        }
        Self {
            _root: root,
            dir,
            main,
            topic,
        }
    }

    fn id(&self, rev: &str) -> CommitId {
        CommitId::parse(&git(&self.dir, &["rev-parse", rev])).unwrap()
    }

    fn integrate(&self, replay: bool) -> Integrated {
        let checkout = JjVcs.open(&self.dir).unwrap();
        let derived = DerivedContentPolicy::keep_target_side();
        let key = RecordKey::Op {
            op: OpId::new_now(),
            n: 1,
        };
        let how = match replay {
            true => Integration::Replay {
                onto: self.id("main"),
                from: self.id("main~1"),
                derived,
                key,
            },
            false => Integration::Merge {
                with: self.id("main"),
                order: MergeOrder::HeadFirst,
                message: "merge".to_owned(),
                notes: Vec::new(),
                derived,
                conclude: Conclude::ByVcs,
                key,
            },
        };
        checkout.integrate(&checkout.view().unwrap(), how).unwrap()
    }
}

/// The versions of the pointer jj's commit of the files holds.
fn held_by_jj(dir: &Path) -> Vec<Option<String>> {
    let repo = jj_workspace(dir).load_at_head().block_on().unwrap();
    let name = jj_lib::ref_name::WorkspaceName::DEFAULT;
    let at = repo.view().get_wc_commit_id(name).unwrap().hex();
    let sub = RepoPath::from_internal_string("sub").unwrap();
    let tree = commit_at(repo.as_ref(), &at).tree();
    let held: Merge<Option<TreeValue>> = tree.path_value(sub).block_on().unwrap();
    held.iter()
        .map(|side| match side {
            Some(TreeValue::GitSubmodule(at)) => Some(at.hex()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_pointer_both_sides_moved_stops_and_stays_in_conflict_for_git_and_jj() {
    for (checked_out, replay) in [(false, false), (false, true), (true, false), (true, true)] {
        let case = format!("checked out {checked_out}, replay {replay}");
        let m = Moved::new(checked_out);
        let stopped = m.integrate(replay);
        let Integrated::Stopped { conflicts, .. } = &stopped else {
            panic!("{case}: {stopped:?}")
        };
        assert_eq!(conflicts[0].path, "sub", "{case}");
        assert_eq!(conflicts[0].kind, ConflictKind::Nested, "{case}");
        let stages = git(&m.dir, &["ls-files", "-u"]);
        assert_eq!(stages.lines().count(), 3, "{case}: {stages}");
        let sub = m.dir.join("sub");
        assert!(sub.is_dir(), "{case}: the submodule's directory went");
        assert_eq!(sub.join("in").exists(), checked_out, "{case}");

        for _ in 0..2 {
            jj_status(&m.dir);
            drop(Session::open(&m.dir).unwrap());
            let held = held_by_jj(&m.dir);
            assert_eq!(held.len(), 3, "{case}: {held:?}");
            for side in [&m.main, &m.topic] {
                assert!(held.contains(&Some(side.clone())), "{case}: {held:?}");
            }
        }
        assert_eq!(git(&m.dir, &["ls-files", "-u"]), stages, "{case}");

        point(&m.dir, &m.topic);
        let checkout = JjVcs.open(&m.dir).unwrap();
        checkout.resume(&checkout.view().unwrap()).unwrap();
        let pointer = git(&m.dir, &["rev-parse", "HEAD:sub"]);
        assert_eq!(pointer, m.topic, "{case}");
        assert_eq!(git(&m.dir, &["rev-parse", "HEAD:t"]).len(), 40, "{case}");
        let status = ["status", "--porcelain", "--ignore-submodules=all"];
        assert_eq!(git(&m.dir, &status), "", "{case}");
        drop(Session::open(&m.dir).unwrap());
        jj_status(&m.dir);
        assert_eq!(held_by_jj(&m.dir), [Some(m.topic.clone())], "{case}");
        assert_eq!(git(&m.dir, &status), "", "{case}");
    }
}

#[test]
fn a_stop_on_a_pointer_ended_by_git_leaves_the_pointer_as_it_was() {
    for replay in [false, true] {
        let m = Moved::new(false);
        m.integrate(replay);
        let end = if replay { "rebase" } else { "merge" };
        git(&m.dir, &[end, "--abort"]);
        drop(Session::open(&m.dir).unwrap());
        jj_status(&m.dir);
        assert_eq!(held_by_jj(&m.dir), [Some(m.topic.clone())], "{end}");
        assert!(m.dir.join("sub").is_dir(), "{end}");
        assert_eq!(git(&m.dir, &["status", "--porcelain"]), "", "{end}");
    }
}

#[test]
fn a_pointer_moved_in_the_next_commit_is_the_one_jj_holds() {
    let m = Moved::new(false);
    drop(Session::open(&m.dir).unwrap());
    point(&m.dir, &m.main);
    drop(Session::open(&m.dir).unwrap());
    assert_eq!(held_by_jj(&m.dir), [Some(m.main.clone())]);
    jj_status(&m.dir);
    assert_eq!(held_by_jj(&m.dir), [Some(m.main.clone())]);
    git(&m.dir, &["rm", "-q", "--cached", "sub"]);
    drop(Session::open(&m.dir).unwrap());
    assert_eq!(held_by_jj(&m.dir), [None]);
}
