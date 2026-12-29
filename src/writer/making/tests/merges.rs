//! Commits with two parents, and the hooks of any commit, held against what git
//! makes of the same in a copy of the weave.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::plan::HeadAt;
    use crate::writer::on_disk::sample::below;

    /// A line of a checkout's branch and one beside it, which merge by themselves.
    pub(in super::super) struct Merge {
        pub(in super::super) at: CheckoutAt,
        head: HeadAt,
        parents: Vec<CommitId>,
        tree: TreeId,
    }

    impl Merge {
        /// The one that was made in the weave, or in what that is a copy of.
        fn at(at: CheckoutAt, branch: BranchAt) -> Self {
            let dir = &at.0;
            let made = ["for-each-ref", "refs/heads/theirs"];
            if git(dir, &made).is_empty() {
                git(dir, &["checkout", "-q", "-b", "theirs", "HEAD~1"]);
                std::fs::write(dir.join("theirs"), "theirs\n").unwrap();
                git(dir, &["add", "theirs"]);
                git(dir, &["commit", "-q", "-m", "theirs"]);
                git(dir, &["checkout", "-q", branch.branch.as_str()]);
            }
            let merged = git(dir, &["merge-tree", "--write-tree", "HEAD", "theirs"]);
            let commit = |of| CommitId::parse(&git(dir, &["rev-parse", of])).unwrap();
            Self {
                parents: ["HEAD", "theirs"].map(commit).into(),
                tree: TreeId::from_object_name(&merged),
                head: branch.into(),
                at,
            }
        }

        pub(in super::super) fn in_a_clone(weave: &Weave) -> Self {
            let branch = BranchAt {
                store: weave.store("b"),
                branch: RawRefName::new("main"),
            };
            Self::at(CheckoutAt(weave.dir.join("b")), branch)
        }

        pub(in super::super) fn in_a_workweave(weave: &Weave) -> Self {
            Self::at(weave.member(), weave.members_branch())
        }

        /// What it comes to as a commit with one parent.
        pub(in super::super) fn in_line(mut self) -> Self {
            self.parents.truncate(1);
            self
        }

        /// The same in a checkout that is on no branch.
        pub(in super::super) fn lone(mut self) -> Self {
            git(&self.at.0, &["checkout", "-q", "--detach"]);
            self.head = HeadAt::Lone(self.head.store().clone());
            self
        }

        /// The same on a commit that the branch isn't at yet: somebody else's,
        /// left with a conflict's markers and white space at a line's end.
        pub(in super::super) fn brought(mut self) -> Self {
            let dir = &self.at.0;
            self.parents[0] = brought_on(dir);
            let merged = git(dir, &["merge-tree", "--write-tree", BROUGHT, "theirs"]);
            self.tree = TreeId::from_object_name(&merged);
            self
        }

        /// One more like it, on where the branch is by now.
        pub(in super::super) fn again(&self) -> Self {
            let dir = &self.at.0;
            git(dir, &["update-ref", "-d", BROUGHT]);
            let mut parents = self.parents.clone();
            parents[0] = brought_on(dir);
            git(dir, &["read-tree", BROUGHT]);
            std::fs::write(dir.join("more"), "more\n").unwrap();
            git(dir, &["add", "more"]);
            let tree = TreeId::from_object_name(&git(dir, &["write-tree"]));
            git(dir, &["reset", "-q", "--hard"]);
            Self {
                at: self.at.clone(),
                head: self.head.clone(),
                parents,
                tree,
            }
        }

        /// The commit that the new one goes on.
        pub(in super::super) fn on(&self) -> &str {
            self.parents[0].as_str()
        }

        fn made_by_git(&self) {
            git(
                &self.at.0,
                &["reset", "-q", "--hard", self.parents[0].as_str()],
            );
            let commit = ["commit", "-q", "-m", "of both"];
            if self.parents.len() == 1 {
                git(&self.at.0, &["read-tree", "-m", "-u", self.tree.as_str()]);
                git(&self.at.0, &commit);
            } else {
                git(&self.at.0, &["merge", "-m", "of both", "theirs"]);
            }
        }

        /// Have the configuration that `of` names define `name` for each of `hooks`.
        fn sets(&self, of: &[&str], name: &str, hooks: &[&str], command: &str) {
            let set = |args: &[&str]| git(&self.at.0, &[&["config"], of, args].concat());
            for hook in hooks {
                set(&["--add", &format!("hook.{name}.event"), hook]);
            }
            set(&[&format!("hook.{name}.command"), command]);
            set(&[&format!("hook.{name}.parallel"), "true"]);
        }

        pub(in super::super) fn hook(&self, name: &str, script: &str) {
            hook_in(&self.head.store().0.join("hooks"), name, script);
        }

        pub(in super::super) fn write(&self, weave: &Weave) -> Result<(), String> {
            let planner = |_: &Snapshot<'_>, mut draft: Draft<Commit>| {
                let new = draft.commit(NewCommit {
                    store: self.head.store().clone(),
                    parents: self.parents.iter().cloned().map(Commit::There).collect(),
                    message: "of both".to_owned(),
                    tree: PlannedTree {
                        planned: self.tree.clone(),
                        pins: Vec::new(),
                    },
                });
                draft.brings(
                    self.at.clone(),
                    self.head.clone(),
                    new,
                    WriteBit::Writable,
                    &[],
                );
                Ok(Planned::Plan(draft))
            };
            match weave
                .writer()
                .write_planned(&planner, &weave.typed("write"))
                .this
            {
                Ok(Planned::Plan(Some(_))) => Ok(()),
                Err(NotWritten::Refused(why)) => Err(why),
                other => panic!("{other:?}"),
            }
        }

        /// The commit it stands at, without what differs from run to run.
        fn stands(&self) -> String {
            let shown = ["log", "-1", "--format=%P%n%T%n%an %ae%n%B"];
            let status = ["status", "--porcelain"];
            [&shown[..], &status]
                .map(|args| git(&self.at.0, args))
                .join("\n")
        }
    }

    const WHAT_A_HOOK_SEES: &str = r#"
{
  echo "== $by $(basename "$0"), $# told, as ${2-nothing}"
  git config --show-scope --name-only --get-regexp '^(hook|core.hookspath)' | grep ^command
  echo "editor $GIT_EDITOR"
  echo "on $(git symbolic-ref HEAD) at $(git rev-parse HEAD) with $(git rev-parse -q --verify MERGE_HEAD)"
  dir=$(git rev-parse --git-dir)
  for of in MERGE_HEAD MERGE_MODE MERGE_MSG; do [ ! -f "$dir/$of" ] || { echo "$of: $(cat "$dir/$of")"; }; done
  echo "is $(git config user.email), of $(git rev-parse --path-format=absolute --git-common-dir | sed 's/.*\/weave\///')"
  git ls-files -s; git diff --name-only; git diff --cached --name-status
  git status --porcelain
  [ -z "$1" ] || { echo "message: $(cat "$1")"; }
  [ -t 0 ] || cat
} >> 'LOG' 2>&1 || echo "exit $?" >> 'LOG'
"#;

    type Of = fn(&Weave) -> Merge;

    const HOOKS: [&str; 4] = [
        "pre-commit",
        "pre-merge-commit",
        "prepare-commit-msg",
        "commit-msg",
    ];

    /// Have every hook note what it sees in `log`: as a file, and by each way
    /// for git's configuration to define it.
    fn note_what_hooks_see(merge: &Merge, log: &Path) {
        let script = WHAT_A_HOOK_SEES.replace("LOG", log.to_str().unwrap());
        for hook in HOOKS {
            merge.hook(hook, &script);
        }
        hook_in(log.parent().unwrap(), "set", &script);
        let script = log.with_file_name("set");
        let own = git(&merge.at.0, &["rev-parse", "--absolute-git-dir"]);
        let included = log.with_file_name("included");
        let included = included.to_str().unwrap();
        let by_folder = format!("includeIf.gitdir:{own}.path");
        git(&merge.at.0, &["config", &by_folder, included]);
        git(&merge.at.0, &["config", "hook.jobs", "8"]);
        for (of, name) in [
            (&["--local"][..], "the store's"),
            (&["--worktree"], "the.checkout's"),
            (&["--file", included], "by folder"),
            (&["--local"], "another"),
            (&["--local"], "off"),
        ] {
            let by = name.replace('\'', "");
            let command = format!("by='{by}' '{}'", script.display());
            merge.sets(of, name, &HOOKS, &command);
        }
        git(&merge.at.0, &["config", "hook.off.enabled", "false"]);
    }

    /// `line` with the store's own folder for the one that hooks are shown.
    fn of_the_store(line: &str) -> &str {
        let shown = line.contains("rwv-scratch-");
        let ends = ["/worktrees/", "/rwv-scratch-"].map(|of| line.find(of));
        let end = ends.into_iter().flatten().min().filter(|_| shown);
        end.map_or(line, |end| &line[..end])
    }

    #[test]
    fn hooks_see_of_a_commit_what_git_shows_them() {
        let runs_set = crate::git::runs_hooks_of_its_config();
        let ways: [Of; 11] = [
            Merge::in_a_clone,
            Merge::in_a_workweave,
            |weave| Merge::in_a_clone(weave).in_line(),
            |weave| Merge::in_a_workweave(weave).in_line(),
            |weave| Merge::in_a_clone(weave).brought(),
            |weave| Merge::in_a_workweave(weave).brought(),
            |weave| Merge::in_a_clone(weave).in_line().brought(),
            |weave| Merge::in_a_workweave(weave).in_line().brought(),
            |weave| Merge::in_a_workweave(weave).lone(),
            |weave| Merge::in_a_clone(weave).lone().brought(),
            |weave| Merge::in_a_workweave(weave).in_line().lone().brought(),
        ];
        for storage in crate::git::ref_storages() {
            for of in ways {
                let dir = crate::tempdir().unwrap();
                let weave = Weave::make(&dir.path().join("template/weave"), storage);
                let at = of(&weave).at.0;
                git(&at, &["config", "user.name", "t"]);
                git(&at, &["config", "extensions.worktreeConfig", "true"]);
                git(&at, &["config", "--worktree", "user.email", "t@t"]);
                let sees = |by: &str, makes: &dyn Fn(&Weave, &Merge)| {
                    let weave = weave.copied(&dir.path().join(by).join("weave"));
                    let merge = of(&weave);
                    let log = dir.path().join(by).join("log");
                    note_what_hooks_see(&merge, &log);
                    makes(&weave, &merge);
                    let log = std::fs::read_to_string(log).unwrap();
                    let log: Vec<_> = log.lines().map(of_the_store).collect();
                    format!("{}\n{}", log.join("\n"), merge.stands())
                };
                let gits = sees("git", &|_, merge| merge.made_by_git());
                let ours = sees("ours", &|weave, merge| merge.write(weave).unwrap());
                assert_eq!(ours, gits, "{storage:?}");
                for by in ["the stores", "the.checkouts", "by folder", "another"] {
                    assert_eq!(gits.contains(&format!("== {by} set")), runs_set, "{gits}");
                }
                assert!(!gits.contains("== off"), "{gits}");
            }
        }
    }

    #[test]
    fn a_hook_that_only_the_config_defines_refuses_and_changes_as_a_file_does() {
        if !crate::git::runs_hooks_of_its_config() {
            return;
        }
        let ways: [(&[&str], Of); 2] = [
            (&MERGES_HOOKS, Merge::in_a_workweave),
            (
                &["pre-commit", "prepare-commit-msg", "commit-msg"],
                |weave| Merge::in_a_clone(weave).in_line(),
            ),
        ];
        for (hooks, of) in ways {
            let (_dir, weave) = made();
            let merge = of(&weave);
            for hook in hooks {
                let refuses = format!("echo '{hook} says no'; false");
                merge.sets(&["--local"], &format!("a = {hook}"), &[hook], &refuses);
                let before = all_but_objects(&weave);
                let why = merge.write(&weave).unwrap_err();
                assert!(why.contains(&format!("{hook} says no")), "{why}");
                assert_eq!(all_but_objects(&weave), before, "{why}");
                let enabled = format!("hook.a = {hook}.enabled");
                git(&merge.at.0, &["config", &enabled, "false"]);
            }
            let changes =
                "f() { echo added > added; git add added; echo 'by a hook' >> \"$1\"; }; f";
            merge.sets(&["--local"], "changes", &["commit-msg"], changes);
            merge.write(&weave).unwrap();
            assert_eq!(git(&merge.at.0, &["show", "HEAD:added"]), "added");
            let message = git(&merge.at.0, &["log", "-1", "--format=%B"]);
            assert_eq!(message, "of both\nby a hook");
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    /// Every file of the weave but the objects in its stores.
    pub(in super::super) fn all_but_objects(weave: &Weave) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = below(&weave.dir);
        files.retain(|file| file.iter().all(|name| name != "objects"));
        let read = |file: PathBuf| (file.clone(), std::fs::read(file).unwrap());
        files.into_iter().map(read).collect()
    }

    const MERGES_HOOKS: [&str; 3] = ["pre-merge-commit", "prepare-commit-msg", "commit-msg"];

    #[test]
    fn what_the_hooks_of_a_merge_add_and_say_comes_with_it() {
        let (_dir, weave) = made();
        let merge = Merge::in_a_workweave(&weave);
        let parents = git(&merge.at.0, &["rev-parse", "HEAD", "theirs"]);
        for hook in MERGES_HOOKS {
            let adds = format!("echo added > by-{hook}; git add by-{hook}");
            let says = format!("[ -z \"$1\" ] || echo 'by {hook}' >> \"$1\"");
            merge.hook(hook, &format!("{adds}; {says}"));
        }
        merge.write(&weave).unwrap();
        let shown = |args: &[&str]| git(&merge.at.0, args);
        assert_eq!(shown(&["rev-parse", "HEAD^1", "HEAD^2"]), parents);
        assert_eq!(
            shown(&["log", "-1", "--format=%B"]),
            "of both\nby prepare-commit-msg\nby commit-msg"
        );
        for hook in MERGES_HOOKS {
            assert_eq!(shown(&["show", &format!("HEAD:by-{hook}")]), "added");
        }
        assert_eq!(shown(&["status", "--porcelain"]), "");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_merge_that_any_hook_refuses_writes_nothing_but_objects() {
        for of in [Merge::in_a_clone, Merge::in_a_workweave] {
            let (_dir, weave) = made();
            let merge = of(&weave);
            for refuses in MERGES_HOOKS {
                for hook in MERGES_HOOKS {
                    let exit = i32::from(hook == refuses);
                    merge.hook(hook, &format!("echo '{hook} says no'; exit {exit}"));
                }
                let before = all_but_objects(&weave);
                let why = merge.write(&weave).unwrap_err();
                assert!(why.contains(&format!("{refuses} says no")), "{why}");
                assert_eq!(all_but_objects(&weave), before, "{why}");
            }
        }
    }
}
