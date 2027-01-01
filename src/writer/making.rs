//! The commits a plan leads to, made before anything else of it is written. The
//! person's hooks are asked meanwhile, and where one refuses, nothing has
//! happened but that commits lie in the store which nothing leads to.

use super::aside::Aside;
use super::effects::Numbered;
use super::{disk, entry, refused, NotWritten, Outcome, Run};
use crate::manifest::RepoPath;
use crate::plan::snapshot::Snapshot;
use crate::plan::{LeadsTo, NewCommit, NewCommits, Plan, Planned};
use crate::tree_path::TreePath;
use crate::vcs::{CommitId, FileChange, ToMake};
use crate::whose::change::{CheckoutAt, Region};
use std::collections::BTreeMap;

/// What was made for the last plan, which the next may lead to as well.
#[derive(Default)]
pub(super) struct Made {
    of: NewCommits,
    commits: Vec<CommitId>,
}

impl Run<'_, '_> {
    /// `plan` with all that it leads to made.
    pub(super) fn settle<C: LeadsTo>(
        &self,
        now: &Snapshot<'_>,
        plan: Plan<C>,
        made: &mut Made,
    ) -> Outcome<Plan> {
        if made.of != *plan.new_commits() {
            made.commits = self.make_all(&plan)?;
            made.of = plan.new_commits().clone();
        }
        match C::settled(plan, now, &made.commits).map_err(NotWritten::Unread)? {
            Planned::Plan(plan) => Ok(plan),
            Planned::Refused(why) => Err(refused(why)),
            Planned::Questions(_) | Planned::Lacks(_) => unreachable!("they come before a plan"),
        }
    }

    fn make_all<C: LeadsTo>(&self, plan: &Plan<C>) -> Outcome<Vec<CommitId>> {
        let mut made = Vec::new();
        for ((commit, unsigned), at) in plan.new_commits().each().zip(plan.made_in()) {
            if (self.writer.stopped)() {
                return Err(refused("it was stopped"));
            }
            let commit = self.make_one((commit, unsigned), at, &made);
            made.push(commit.map_err(refused)?);
        }
        Ok(made)
    }

    fn make_one(
        &self,
        (commit, unsigned): (&NewCommit, bool),
        at: Option<&CheckoutAt>,
        made: &[CommitId],
    ) -> Result<CommitId, String> {
        let files = self.writer.files;
        let parents = commit.parents.iter().cloned();
        let mut to_make = ToMake {
            tree: commit.tree.planned.clone(),
            parents: parents.map(|parent| parent.once_made(made)).collect(),
            message: commit.message.clone(),
            unsigned,
        };
        let pinned = self.pinned(commit, made)?;
        if !pinned.is_empty() {
            let tree = self.effects.make("write pins", |by| {
                files.tree_with(by, &commit.store, &to_make.tree, &pinned)
            });
            to_make.tree = tree.map_err(|e| format!("{}: {e:#}", commit.store))?;
        }
        let dir = at.map_or(&commit.store.0, |at| &at.0);
        let said = |e| format!("{}: {e:#}", dir.display());
        if files.has_hooks_for(dir, &to_make).map_err(said)? {
            let Some(at) = at else {
                return Err(format!(
                    "{commit} is to be made where hooks have a say, and no checkout comes to it \
                     for them to run in"
                ));
            };
            to_make = self.asked(at, to_make)?;
        }
        self.effects
            .make("make a commit", |by| files.make(by, dir, &to_make))
            .map_err(said)
    }

    /// The files of `commit` in which it pins others, each with their commits.
    fn pinned(&self, commit: &NewCommit, made: &[CommitId]) -> Result<Vec<FileChange>, String> {
        let mut pins: BTreeMap<&TreePath, Vec<(&RepoPath, CommitId)>> = BTreeMap::new();
        for (at, to) in &commit.tree.pins {
            let Region::Pin(member) = &at.region else {
                return Err(format!("{at} is no pin"));
            };
            let to = to.clone().once_made(made);
            pins.entry(&at.file.path).or_default().push((member, to));
        }
        let of_file = |(path, pins): (&TreePath, Vec<(&RepoPath, CommitId)>)| {
            let said = |why: String| format!("{path} of {commit}: {why}");
            let files = self.writer.files;
            let text = files.text_in(&commit.store, &commit.tree.planned, path);
            let text = text.map_err(|e| said(format!("{e:#}")))?;
            let pins: Vec<_> = pins.iter().map(|(member, to)| (*member, to)).collect();
            let text = crate::lock::text_with_pins(&String::from_utf8_lossy(&text), &pins);
            Ok(FileChange {
                path: path.clone(),
                content: Some(text.map_err(|e| said(format!("{e:#}")))?.into_bytes()),
            })
        };
        pins.into_iter().map(of_file).collect()
    }

    /// `commit` as the hooks of the checkout at `at` leave it.
    fn asked(&self, at: &CheckoutAt, commit: ToMake) -> Result<ToMake, String> {
        let aside = Aside::within(&at.0, &entry::new_id(entry::now_ms()));
        let folder = aside.new_texts();
        let files = self.writer.files;
        let asked = self.claim_aside(&aside).and_then(|()| {
            self.effects
                .make("lay a commit aside", |by| {
                    files.lay_whole(by, at, &commit, &folder)
                })
                .map_err(|e| format!("{e:#}"))?;
            let ask = |by: &Numbered| files.ask_hooks(by, at, commit, &folder);
            self.effects
                .waiting(|| self.effects.make("ask the hooks", ask))
                .map_err(|e| format!("{e:#}"))?
        });
        let _ = self.effects.make("remove what was laid for hooks", |by| {
            disk::sweep_aside(by, &folder)
        });
        self.remove_aside(&aside);
        asked.map_err(|why| format!("{at}: {why}"))
    }
}

#[cfg(test)]
pub(super) mod tests {
    mod below;
    mod merges;
    #[cfg(unix)]
    mod signed;
    #[cfg(unix)]
    mod two;

    use super::super::on_disk::sample::{git, made, text, Weave};
    use super::super::{NotWritten, Went, Writer};
    use super::*;
    use crate::plan::{Commit, Draft, FileAt, Otherwise, Planned, PlannedTree};
    use crate::vcs::{RawRefName, Tracked, TreeId, WriteBit};
    use crate::whose::change::{BranchAt, PathAt, RegionAt};
    use crate::whose::facts::Unread;
    use crate::writer::Ended;
    use std::path::{Path, PathBuf};

    const LOCK: &str = "rwv.lock";
    const MEMBER: &str = "github/x/a";

    fn tree_of(dir: &Path, of: &str) -> TreeId {
        TreeId::from_object_name(&git(dir, &["rev-parse", &format!("{of}^{{tree}}")]))
    }

    fn hook_in(hooks: &Path, name: &str, script: &str) {
        std::fs::create_dir_all(hooks).unwrap();
        crate::write_executable(&hooks.join(name), format!("#!/bin/sh\n{script}\n"));
    }

    const BROUGHT: &str = "refs/x/brought";

    /// The commit after the one that the checkout at `dir` stays at: somebody
    /// else's, left with a conflict's markers and white space at a line's end.
    fn brought_on(dir: &Path) -> CommitId {
        if git(dir, &["for-each-ref", BROUGHT]).is_empty() {
            let stands = git(dir, &["rev-parse", "HEAD"]);
            let text = "<<<<<<< a\nx  \n=======\ny\n>>>>>>> b\n";
            let stood = std::fs::read_to_string(dir.join("brought")).unwrap_or_default();
            std::fs::write(dir.join("brought"), stood + text).unwrap();
            git(dir, &["add", "brought"]);
            git(dir, &["commit", "-q", "--no-verify", "-m", "brought"]);
            git(dir, &["update-ref", BROUGHT, "HEAD"]);
            git(dir, &["reset", "-q", "--keep", &stands]);
        }
        CommitId::parse(&git(dir, &["rev-parse", BROUGHT])).unwrap()
    }

    /// A project in the clone "b" that pins the member, with an edit of a
    /// person's, and the tree of its next commit.
    pub(in super::super) struct Project {
        pub(in super::super) at: CheckoutAt,
        next: TreeId,
        conflict: [Option<Tracked>; 3],
    }

    impl Project {
        pub(in super::super) fn made(weave: &Weave) -> Self {
            let b = weave.dir.join("b");
            let pin = |to: &CommitId| {
                format!(
                    "{{\"repositories\": {{\"{MEMBER}\": {{\"type\": \"git\", \"url\": \
                     \"https://example.invalid/a.git\", \"version\": \"{to}\"}}}}}}\n"
                )
            };
            std::fs::write(b.join(LOCK), pin(&weave.commit("a", "before"))).unwrap();
            std::fs::write(b.join("own"), "own\n").unwrap();
            git(&b, &["add", "."]);
            git(&b, &["commit", "-q", "-m", "a project"]);
            std::fs::write(b.join("new"), "new\n").unwrap();
            git(&b, &["add", "."]);
            let next = git(&b, &["write-tree"]);
            git(&b, &["update-ref", "refs/x/next", &next]);
            git(&b, &["reset", "-q", "--hard"]);
            std::fs::write(b.join("own"), "a person's\n").unwrap();
            Self::of(weave)
        }

        /// The same whose next commit goes on one the branch isn't at yet.
        #[cfg(unix)]
        pub(in super::super) fn brought(weave: &Weave) -> Self {
            let b = Self::made(weave).at.0;
            brought_on(&b);
            let text = git(&b, &["rev-parse", &format!("{BROUGHT}:brought")]);
            let of_it = format!("100644,{text},brought");
            git(&b, &["read-tree", "refs/x/next"]);
            git(&b, &["update-index", "--add", "--cacheinfo", &of_it]);
            let next = git(&b, &["write-tree"]);
            git(&b, &["update-ref", "refs/x/next", &next]);
            git(&b, &["reset", "-q"]);
            Self::of(weave)
        }

        /// The one that was made in `weave`, or in what that is a copy of.
        pub(in super::super) fn of(weave: &Weave) -> Self {
            let b = weave.dir.join("b");
            let next = git(&b, &["rev-parse", "refs/x/next"]);
            let text = |of: &str| {
                let id = git(&b, &["rev-parse", &format!("refs/x/{of}:f")]);
                let mode = "100644".to_owned();
                Some(Tracked { mode, id })
            };
            Self {
                next: TreeId::from_object_name(&next),
                conflict: ["one", "two", "three"].map(text),
                at: CheckoutAt(b),
            }
        }

        /// `f` in conflict, and in its file what `of` has.
        fn in_conflict(&self, of: &str) -> Otherwise {
            let id = git(&self.at.0, &["rev-parse", &format!("{of}:f")]);
            let mode = "100644".to_owned();
            let file = Some(Tracked { mode, id });
            Otherwise {
                conflicts: [("f".into(), (self.conflict.clone(), file))].into(),
                ..Otherwise::default()
            }
        }

        /// Lead the member to a new commit, and the project to one that pins it.
        fn plan(
            &self,
            weave: &Weave,
            mut draft: Draft<Commit>,
            otherwise: Otherwise,
        ) -> Result<Planned<Draft<Commit>>, Unread> {
            let member = weave.member();
            let of_member = draft.commit(NewCommit {
                store: weave.store("a"),
                parents: vec![Commit::There(weave.commit("a", "before"))],
                message: "of the member".to_owned(),
                tree: PlannedTree {
                    planned: tree_of(&member.0, "refs/x/after"),
                    pins: Vec::new(),
                },
            });
            draft.brings(
                member,
                weave.members_branch(),
                of_member.clone(),
                WriteBit::Writable,
                &[],
            );
            let file = PathAt {
                checkout: self.at.clone(),
                path: LOCK.into(),
            };
            let region = Region::Pin(RepoPath::new(MEMBER).unwrap());
            let brought = git(&self.at.0, &["for-each-ref", BROUGHT]);
            let on = if brought.is_empty() { "HEAD" } else { BROUGHT };
            let head = CommitId::parse(&git(&self.at.0, &["rev-parse", on])).unwrap();
            let of_project = draft.commit(NewCommit {
                store: weave.store("b"),
                parents: vec![Commit::There(head)],
                message: "of the project\n\ndrop: this".to_owned(),
                tree: PlannedTree {
                    planned: self.next.clone(),
                    pins: vec![(RegionAt { file, region }, of_member)],
                },
            });
            let branch = BranchAt {
                store: weave.store("b"),
                branch: RawRefName::new("main"),
            };
            draft.brings_otherwise(
                self.at.clone(),
                branch,
                of_project,
                WriteBit::Writable,
                &[],
                otherwise,
            );
            Ok(Planned::Plan(draft))
        }

        fn write(&self, weave: &Weave, otherwise: &Otherwise) -> Went<Planned<Option<Ended>>> {
            self.write_with(&weave.writer(), weave, otherwise)
        }

        pub(in super::super) fn write_with(
            &self,
            writer: &Writer<'_>,
            weave: &Weave,
            otherwise: &Otherwise,
        ) -> Went<Planned<Option<Ended>>> {
            let planner =
                |_: &Snapshot<'_>, draft: Draft<Commit>| self.plan(weave, draft, otherwise.clone());
            writer.write_planned(&planner, &weave.typed("write"))
        }

        pub(in super::super) fn hook(&self, name: &str, script: &str) {
            hook_in(&self.at.0.join(".git/hooks"), name, script);
        }

        fn status(&self) -> String {
            let args = ["status", "--porcelain", "--untracked-files=all"];
            git(&self.at.0, &args)
        }

        fn has(&self, path: &str) -> Option<String> {
            std::fs::read_to_string(self.at.0.join(path)).ok()
        }

        /// Whether both stand at their new commits, the one pinned by the other.
        pub(in super::super) fn is_at_the_new_ones(&self, weave: &Weave) -> bool {
            let member = git(&weave.member().0, &["rev-parse", "HEAD"]);
            let pinned = |lock: String| lock.contains(&member);
            member != weave.commit("a", "before").as_str()
                && self.has(LOCK).is_some_and(pinned)
                && self.has("new").as_deref() == Some("new\n")
                && pinned(git(&self.at.0, &["show", &format!("HEAD:{LOCK}")]))
        }

        /// What tells where both stand, and what a person has in the project. A
        /// folder of a killed run's may lie untracked.
        pub(in super::super) fn stands(&self, weave: &Weave) -> [String; 6] {
            let member = &weave.member().0;
            let tracked = ["status", "--porcelain", "--untracked-files=no"];
            [
                git(member, &["rev-parse", "HEAD"]),
                git(member, &tracked),
                git(&self.at.0, &["rev-parse", "HEAD"]),
                git(&self.at.0, &["ls-files", "-s"]),
                git(&self.at.0, &tracked),
                self.has("own").unwrap_or_default(),
            ]
        }
    }

    fn undo(weave: &Weave) {
        let writer = weave.writer();
        let kept = writer.finished(&weave.store("a")).unwrap();
        let undo = writer
            .taking_back(kept[0].as_ref().unwrap())
            .unwrap()
            .unwrap();
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
    }

    #[cfg(unix)]
    #[cfg(unix)]
    #[test]
    fn hooks_are_shown_a_commit_without_what_is_left_out_and_nothing_is_fetched_for_it() {
        let (_dir, weave) = made();
        let project = Project::made(&weave);
        let b = project.at.0.clone();
        let (told, ran) = (weave.dir.join("told"), weave.dir.join("ran"));
        git(&b, &["sparse-checkout", "set", "--no-cone", "/*", "!/new"]);
        let lost = git(&b, &["rev-parse", "refs/x/next:new"]);
        let objects = b.join(".git/objects");
        std::fs::remove_file(objects.join(&lost[..2]).join(&lost[2..])).unwrap();
        let asked = format!("touch '{}'; git-upload-pack", told.display());
        git(&b, &["config", "remote.o.url", "/nowhere"]);
        git(&b, &["config", "remote.o.uploadpack", &asked]);
        git(&b, &["config", "remote.o.promisor", "true"]);
        let hook = format!("ls > '{}'; git diff --cached --name-only", ran.display());
        project.hook("pre-commit", &hook);

        let went = project.write(&weave, &Otherwise::default()).this;

        assert!(matches!(went, Ok(Planned::Plan(Some(_)))), "{went:?}");
        let shown = std::fs::read_to_string(ran).unwrap();
        assert!(shown.contains("own") && !shown.contains("new"), "{shown}");
        assert!(!told.exists());
        let has = git(&b, &["ls-tree", "--name-only", "HEAD"]);
        assert!(has.lines().any(|name| name == "new"), "{has}");
    }

    #[test]
    fn what_a_hook_waits_for_is_let_go_of_while_it_runs_and_held_again() {
        use crate::writer::effects::Watch;
        use std::cell::Cell;

        /// Holds the file for as long as no hook runs.
        struct Holds {
            file: PathBuf,
            asked: Cell<usize>,
        }

        impl Watch for Holds {
            fn before(&self, _: usize, _: &str, _: &[u32]) {}

            fn after(&self, _: usize) {}

            fn before_a_wait(&self) {
                std::fs::remove_file(&self.file).unwrap();
            }

            fn after_a_wait(&self) {
                std::fs::write(&self.file, "").unwrap();
                self.asked.set(self.asked.get() + 1);
            }

            fn sees_each(&self) -> bool {
                true
            }
        }

        for (then, goes) in [("exit 0", true), ("exit 1", false)] {
            let (_dir, weave) = made();
            let project = Project::made(&weave);
            let file = weave.dir.join("held");
            let script = format!(
                "for i in $(seq 100); do [ -e '{}' ] || {then}; sleep 0.1; done; exit 1",
                file.display()
            );
            project.hook("pre-commit", &script);
            let holds = Holds {
                file: file.clone(),
                asked: Cell::new(0),
            };
            std::fs::write(&file, "").unwrap();
            let writer = weave.watched(&holds);
            let went = project.write_with(&writer, &weave, &Otherwise::default());
            assert_eq!(went.this.is_ok(), goes, "{then}: {went:?}");
            assert_eq!(holds.asked.get(), 1, "{then}");
            assert!(file.exists(), "{then}");
        }
    }

    #[test]
    fn a_project_goes_to_a_commit_that_pins_one_made_with_it() {
        let (_dir, weave) = made();
        let project = Project::made(&weave);
        let before = project.stands(&weave);
        let went = project.write(&weave, &Otherwise::default()).this;
        assert!(matches!(went, Ok(Planned::Plan(Some(_)))), "{went:?}");
        assert!(project.is_at_the_new_ones(&weave));
        assert_eq!(project.status(), "M own");
        assert_eq!(project.has("own").unwrap(), "a person's\n");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        undo(&weave);
        assert_eq!(project.stands(&weave), before);
        assert_eq!(project.has("new"), None);
    }

    #[test]
    fn hooks_see_what_will_be_committed_and_what_they_change_comes_with_it() {
        let (_dir, weave) = made();
        let project = Project::made(&weave);
        let old = weave.commit("a", "before");
        project.hook(
            "pre-commit",
            &format!(
                "test \"$(cat own new)\" = \"own\nnew\" || {{ echo sees others; exit 1; }}\n\
                 grep -q {old} rwv.lock && {{ echo sees the old pin; exit 1; }}\n\
                 git diff --quiet || {{ echo sees edits; exit 1; }}\n\
                 echo added > by-hook; echo mended > f; git add by-hook f; echo stays > unstaged"
            ),
        );
        project.hook(
            "commit-msg",
            "sed /^drop/d \"$1\" > \"$1.x\"; mv \"$1.x\" \"$1\"",
        );
        let before = project.stands(&weave);
        let went = project.write(&weave, &project.in_conflict("HEAD")).this;
        assert!(matches!(went, Ok(Planned::Plan(Some(_)))), "{went:?}");
        assert!(project.is_at_the_new_ones(&weave));
        assert_eq!(project.has("by-hook").unwrap(), "added\n");
        assert_eq!(project.has("f").unwrap(), "mended\n");
        assert_eq!(project.has("unstaged"), None);
        assert_eq!(project.status(), "UU f\n M own");
        let message = git(&project.at.0, &["log", "-1", "--format=%B"]);
        assert_eq!(message.trim_end(), "of the project");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        undo(&weave);
        assert_eq!(project.stands(&weave), before);
        assert_eq!(project.has("by-hook"), None);
    }

    #[test]
    fn a_hook_that_changes_a_file_in_conflict_with_a_text_of_its_own_is_told_so() {
        let (_dir, weave) = made();
        let project = Project::made(&weave);
        project.hook("pre-commit", "echo mended > f; git add f");
        let before = project.stands(&weave);
        let went = project
            .write(&weave, &project.in_conflict("refs/x/one"))
            .this;
        let Err(NotWritten::Refused(why)) = went else {
            panic!("{went:?}");
        };
        assert!(
            why.contains("f: it was changed as the commit was made"),
            "{why}"
        );
        assert_eq!(project.stands(&weave), before);
    }

    #[test]
    fn a_hook_that_refuses_or_brings_what_is_in_the_way_leaves_all_as_it_was() {
        type Disturbs = fn(&Project);
        let ways: [(&str, &str, &str, Disturbs); 4] = [
            ("pre-commit", "echo not so; exit 3", "not so", |_| {}),
            ("commit-msg", "echo nor so; exit 1", "nor so", |_| {}),
            ("commit-msg", ": > \"$1\"", "no message", |_| {}),
            (
                "pre-commit",
                "echo added > by-hook; git add by-hook",
                "by-hook: a file that git doesn't track",
                |project| std::fs::write(project.at.0.join("by-hook"), "theirs").unwrap(),
            ),
        ];
        for (hook, script, expected, disturbs) in ways {
            let (_dir, weave) = made();
            let project = Project::made(&weave);
            project.hook(hook, script);
            disturbs(&project);
            let (before, theirs) = (project.stands(&weave), project.has("by-hook"));
            let went = project.write(&weave, &Otherwise::default()).this;
            let Err(NotWritten::Refused(why)) = went else {
                panic!("{expected}: {went:?}");
            };
            assert!(why.contains(expected), "{why}");
            assert_eq!(project.stands(&weave), before, "{why}");
            assert_eq!(project.has("by-hook"), theirs, "{why}");
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{why}");
        }
    }

    #[test]
    fn a_file_that_a_hook_brings_is_not_written_beside_it_in_one_go() {
        let (_dir, weave) = made();
        let project = Project::made(&weave);
        project.hook("pre-commit", "echo added > by-hook; git add by-hook");
        let before = project.stands(&weave);
        let planner = |_: &Snapshot<'_>, mut draft: Draft<Commit>| {
            let file = PathAt {
                checkout: project.at.clone(),
                path: "by-hook".into(),
            };
            draft.writes(FileAt::InCheckout(file), text("mine"));
            project.plan(&weave, draft, Otherwise::default())
        };
        let writer = weave.writer();
        let went = writer.write_planned(&planner, &weave.typed("write")).this;
        let Err(NotWritten::Refused(why)) = went else {
            panic!("{went:?}, and {:?} stands", project.has("by-hook"));
        };
        assert!(why.contains("in one go"), "{why}");
        assert_eq!(project.stands(&weave), before);
        assert_eq!(project.has("by-hook"), None);
    }

    #[test]
    fn hooks_by_a_relative_path_are_those_of_the_checkout_tracked_or_not() {
        for (hooks, tracked) in [(".husky/_", false), (".githooks", true)] {
            let (_dir, weave) = made();
            let b = weave.dir.join("b");
            hook_in(&b.join(hooks), "pre-commit", "echo not so; exit 1");
            if !tracked {
                std::fs::write(b.join(".gitignore"), hooks).unwrap();
            }
            let project = Project::made(&weave);
            git(&b, &["config", "core.hooksPath", hooks]);
            let before = project.stands(&weave);
            let went = project.write(&weave, &Otherwise::default()).this;
            let Err(NotWritten::Refused(why)) = went else {
                panic!("{hooks}: {went:?}");
            };
            assert!(why.contains("not so"), "{why}");
            assert_eq!(project.stands(&weave), before, "{hooks}");
        }
    }

    #[test]
    fn a_hook_that_asks_git_of_its_own_accord_finds_the_checkout_and_its_settings() {
        let (_dir, weave) = made();
        let b = weave.dir.join("b");
        let asks = "unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE\n\
                    top=$(git rev-parse --show-toplevel)\n\
                    echo \"$(cat \"$top/own\"), $(git config --get core.hooksPath)\" > \"$1\"";
        hook_in(&b.join(".githooks"), "commit-msg", asks);
        let project = Project::made(&weave);
        git(&b, &["config", "core.hooksPath", ".githooks"]);
        let went = project.write(&weave, &Otherwise::default()).this;
        assert!(matches!(went, Ok(Planned::Plan(Some(_)))), "{went:?}");
        let message = git(&b, &["log", "-1", "--format=%B"]);
        assert_eq!(message.trim_end(), "a person's, .githooks");
    }

    /// The binary that was built beside this test's own.
    #[cfg(unix)]
    fn rwv() -> Option<PathBuf> {
        let own = std::env::current_exe().unwrap();
        let rwv = own.parent()?.parent()?.join("rwv");
        rwv.is_file().then_some(rwv)
    }

    /// Were it to wait for the run that its hook belongs to, neither would end.
    #[cfg(unix)]
    #[test]
    fn a_hook_that_asks_rwv_of_the_weave_is_answered_as_anywhere_in_the_project() {
        let Some(rwv) = rwv() else {
            return crate::report_skip("no rwv was built beside this test");
        };
        let dir = crate::tempdir().unwrap();
        let weave = Weave {
            dir: dir.path().join("weave"),
        };
        let asks = |at: &Path, args: &[&str]| {
            let mut asks = crate::test_env::command(&rwv);
            let out = asks.args(args).current_dir(at).output().unwrap();
            let said = String::from_utf8_lossy(&out.stderr).into_owned();
            assert!(out.status.success(), "{args:?}: {said}");
            String::from_utf8(out.stdout).unwrap()
        };
        let member = weave.dir.join(MEMBER);
        std::fs::create_dir_all(&member).unwrap();
        git(&member, &["init", "-q", "--initial-branch=main"]);
        git(&member, &["commit", "-q", "--allow-empty", "-m", "one"]);
        let url = "https://example.invalid/a.git";
        git(&member, &["remote", "add", "origin", url]);
        std::fs::create_dir(weave.dir.join("projects")).unwrap();
        asks(&weave.dir, &["init", "--history", "merge", "p"]);
        let project = weave.dir.join("projects/p");
        let manifest = project.join("rwv.toml");
        let listed = format!(
            "[repositories.\"{MEMBER}\"]\ntype = \"git\"\nurl = \"{url}\"\n\
             branch = \"main\"\nrole = \"owned\"\n"
        );
        let text = std::fs::read_to_string(&manifest).unwrap() + &listed;
        std::fs::write(&manifest, text).unwrap();
        asks(&project, &["lock"]);
        git(&project, &["commit", "-q", "-a", "-m", "a member"]);
        asks(&project, &["workweave", "create", "seat"]);
        let seats = asks(&project, &["workweave", "list", "--json"]);
        let seats: serde_json::Value = serde_json::from_str(&seats).unwrap();
        let seat = PathBuf::from(seats["workweaves"][0]["path"].as_str().unwrap());

        let answers = [
            dir.path().join("in-gits-hands"),
            dir.path().join("by-itself"),
        ];
        let [first, second] = answers.each_ref().map(|at| at.display());
        let hook = format!(
            "'{0}' status --json > '{first}' || exit 1\n\
             unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE\n\
             '{0}' status --json > '{second}' || exit 1",
            rwv.display()
        );
        hook_in(&project.join(".git/hooks"), "commit-msg", &hook);
        for (workspace, branch) in [(&weave.dir, "main"), (&seat, "p--seat")] {
            let at = CheckoutAt(workspace.join("projects/p"));
            let store = weave.store("projects/p");
            std::fs::write(at.0.join("new"), branch).unwrap();
            git(&at.0, &["add", "new"]);
            let next = TreeId::from_object_name(&git(&at.0, &["write-tree"]));
            git(&at.0, &["reset", "-q", "--hard"]);
            let head = CommitId::parse(&git(&at.0, &["rev-parse", "HEAD"])).unwrap();
            let planner = |_: &Snapshot<'_>, mut draft: Draft<Commit>| {
                let new = draft.commit(NewCommit {
                    store: store.clone(),
                    parents: vec![Commit::There(head.clone())],
                    message: "new".to_owned(),
                    tree: PlannedTree {
                        planned: next.clone(),
                        pins: Vec::new(),
                    },
                });
                let branch = BranchAt {
                    store: store.clone(),
                    branch: RawRefName::new(branch),
                };
                draft.brings(at.clone(), branch, new, WriteBit::Writable, &[]);
                Ok(Planned::Plan(draft))
            };
            let mut typed = weave.typed("write");
            typed.kept_in = Some(store.clone());
            let went = weave.writer().write_planned(&planner, &typed).this;
            assert!(matches!(went, Ok(Planned::Plan(Some(_)))), "{went:?}");
            for answer in &answers {
                let text = std::fs::read(answer).unwrap();
                let told: serde_json::Value = serde_json::from_slice(&text).unwrap();
                let member = workspace.join(MEMBER);
                assert_eq!(
                    told["repos"][0]["absolute_path"].as_str(),
                    member.to_str(),
                    "{branch}: {told}"
                );
                std::fs::remove_file(answer).unwrap();
            }
        }
    }

    #[test]
    fn a_commit_that_no_checkout_comes_to_is_not_made_past_the_hooks() {
        let (_dir, weave) = made();
        let project = Project::made(&weave);
        let write = || {
            let planner = |_: &Snapshot<'_>, mut draft: Draft<Commit>| {
                let new = draft.commit(NewCommit {
                    store: weave.store("b"),
                    parents: vec![Commit::There(weave.commit("b", "one"))],
                    message: "apart".to_owned(),
                    tree: PlannedTree {
                        planned: project.next.clone(),
                        pins: Vec::new(),
                    },
                });
                draft.moves(weave.branch("b", "moves"), Some(new));
                Ok(Planned::Plan(draft))
            };
            let writer = weave.writer();
            writer.write_planned(&planner, &weave.typed("write")).this
        };
        project.hook("pre-commit", "exit 0");
        let went = write();
        assert!(matches!(went, Err(NotWritten::Refused(_))), "{went:?}");
        std::fs::remove_file(project.at.0.join(".git/hooks/pre-commit")).unwrap();
        let went = write();
        assert!(matches!(went, Ok(Planned::Plan(Some(_)))), "{went:?}");
    }
}
