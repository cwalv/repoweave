//! Commits with two parents, held against what `git merge` makes of the same
//! two in a copy of the weave.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::writer::on_disk::sample::below;

    /// A line of a checkout's branch and one beside it, which merge by themselves.
    pub(in super::super) struct Merge {
        pub(in super::super) at: CheckoutAt,
        branch: BranchAt,
        parents: [CommitId; 2],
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
                parents: ["HEAD", "theirs"].map(commit),
                tree: TreeId::from_object_name(&merged),
                branch,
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

        fn in_a_workweave(weave: &Weave) -> Self {
            Self::at(weave.member(), weave.members_branch())
        }

        pub(in super::super) fn hook(&self, name: &str, script: &str) {
            hook_in(&self.branch.store.0.join("hooks"), name, script);
        }

        pub(in super::super) fn write(&self, weave: &Weave) -> Result<(), String> {
            let planner = |_: &Snapshot<'_>, mut draft: Draft<Commit>| {
                let new = draft.commit(NewCommit {
                    store: self.branch.store.clone(),
                    parents: self.parents.iter().cloned().map(Commit::There).collect(),
                    message: "of both".to_owned(),
                    tree: PlannedTree {
                        planned: self.tree.clone(),
                        pins: Vec::new(),
                    },
                });
                draft.brings(self.at.clone(), self.branch.clone(), new);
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
  echo "== $(basename "$0"), $# told, as ${2-nothing}"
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

    #[test]
    fn hooks_see_of_a_commit_with_two_parents_what_git_merge_shows_them() {
        for storage in crate::git::ref_storages() {
            for of in [Merge::in_a_clone, Merge::in_a_workweave] {
                let dir = crate::tempdir().unwrap();
                let weave = Weave::make(&dir.path().join("template/weave"), storage);
                let at = of(&weave).at.0;
                git(&at, &["config", "user.name", "t"]);
                git(&at, &["config", "extensions.worktreeConfig", "true"]);
                git(&at, &["config", "--worktree", "user.email", "t@t"]);
                let sees = |by: &str, merges: &dyn Fn(&Weave, &Merge)| {
                    let weave = weave.copied(&dir.path().join(by).join("weave"));
                    let merge = of(&weave);
                    let log = dir.path().join(by).join("log");
                    let script = WHAT_A_HOOK_SEES.replace("LOG", log.to_str().unwrap());
                    for hook in [
                        "pre-commit",
                        "pre-merge-commit",
                        "prepare-commit-msg",
                        "commit-msg",
                    ] {
                        merge.hook(hook, &script);
                    }
                    merges(&weave, &merge);
                    let log = std::fs::read_to_string(log).unwrap();
                    format!("{log}{}", merge.stands())
                };
                let gits = sees("git", &|_, merge| {
                    git(&merge.at.0, &["merge", "-m", "of both", "theirs"]);
                });
                let ours = sees("ours", &|weave, merge| merge.write(weave).unwrap());
                assert_eq!(ours, gits, "{storage:?}");
            }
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
