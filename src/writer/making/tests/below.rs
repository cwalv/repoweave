//! Hooks of a commit that goes on another than the one its branch is at.

#[cfg(test)]
mod tests {
    use super::super::merges::tests::{all_but_objects, Merge};
    use super::super::*;
    use crate::writer::on_disk::sample::below;

    type Of = fn(&Weave) -> Merge;

    const WAYS: [(&str, Of); 6] = [
        ("pre-merge-commit", |weave| {
            Merge::in_a_clone(weave).brought()
        }),
        ("pre-merge-commit", |weave| {
            Merge::in_a_workweave(weave).brought()
        }),
        ("pre-commit", |weave| {
            Merge::in_a_clone(weave).in_line().brought()
        }),
        ("pre-commit", |weave| {
            Merge::in_a_workweave(weave).in_line().brought()
        }),
        ("pre-merge-commit", |weave| {
            Merge::in_a_clone(weave).lone().brought()
        }),
        ("pre-commit", |weave| {
            Merge::in_a_workweave(weave).in_line().lone().brought()
        }),
    ];

    /// Every way, in a store of each kind.
    fn each(test: impl Fn(&Weave, &str, &Merge)) {
        by(&WAYS, test);
    }

    fn by(ways: &[(&str, Of)], test: impl Fn(&Weave, &str, &Merge)) {
        for storage in crate::git::ref_storages() {
            for (hook, of) in ways {
                let dir = crate::tempdir().unwrap();
                let weave = Weave::make(&dir.path().join("weave"), storage);
                let merge = of(&weave);
                test(&weave, hook, &merge);
                assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
                let shown = |file: &PathBuf| file.to_string_lossy().contains("rwv-scratch-");
                assert!(!below(&weave.dir).iter().any(shown));
            }
        }
    }

    /// The one that git brings with it.
    const SAMPLE: &str = "git diff-index --check --cached HEAD -- || exit 1";

    #[test]
    fn a_hook_that_checks_what_is_new_passes_what_was_brought_and_refuses_what_is_not() {
        each(|weave, hook, merge| {
            merge.hook(hook, SAMPLE);
            merge.hook("commit-msg", "echo 'x  ' > own; git add own");
            merge.write(weave).unwrap();
            assert_eq!(git(&merge.at.0, &["show", "HEAD:own"]), "x");
            merge.hook(hook, &format!("echo 'y  ' > own; git add own\n{SAMPLE}"));
            let again = merge.again();
            let before = all_but_objects(weave);
            let why = again.write(weave).unwrap_err();
            assert!(why.contains("own:1: trailing whitespace"), "{why}");
            assert!(!why.contains("brought"), "{why}");
            assert_eq!(all_but_objects(weave), before, "{why}");
        });
    }

    #[test]
    fn only_a_commit_on_another_than_the_branchs_is_shown_in_a_git_directory_of_its_own() {
        for (brought, of) in [
            (false, (|weave| Merge::in_a_clone(weave).in_line()) as Of),
            (false, |weave| Merge::in_a_workweave(weave).in_line()),
            (true, WAYS[2].1),
            (true, WAYS[3].1),
        ] {
            let (_dir, weave) = made();
            let merge = of(&weave);
            merge.hook(
                "pre-commit",
                "git rev-parse --git-dir > by-hook; git add by-hook",
            );
            merge.write(&weave).unwrap();
            let shown = git(&merge.at.0, &["show", "HEAD:by-hook"]);
            assert_eq!(shown.contains("rwv-scratch-"), brought, "{shown}");
        }
    }

    /// What a `git fetch` in a hook writes, and a tool in the git directory.
    const WRITES: &str = "
    dir=$(git rev-parse --git-dir); common=$(git rev-parse --git-common-dir)
    git tag by-hook && git update-ref refs/remotes/o/main HEAD
    git update-ref refs/heads/moves HEAD && git update-ref -d refs/heads/goes
    git symbolic-ref refs/remotes/o/HEAD refs/remotes/o/main
    mkdir -p $common/info $common/lfs/new && echo kept > $common/lfs/new/text
    echo cached > $dir/a-cache; echo 1 >> $common/a-note; echo out >> $common/info/exclude
    git rev-parse $(echo of a hook | git hash-object -w --stdin) > $common/object";

    #[test]
    fn what_a_hook_writes_in_the_store_comes_to_it_though_it_refuses() {
        each(|weave, hook, merge| {
            let shown = |args: &[&str]| git(&merge.at.0, args);
            let own = PathBuf::from(shown(&["rev-parse", "--absolute-git-dir"]));
            let common = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
            let store = PathBuf::from(shown(&common));
            std::fs::write(store.join("a-note"), "0\n").unwrap();
            merge.hook(hook, &format!("{WRITES}\nexit 1"));
            let stood = shown(&["rev-parse", "HEAD"]);
            let why = merge.write(weave).unwrap_err();
            assert!(why.ends_with("refused:") || !why.contains(';'), "{why}");
            assert_eq!(shown(&["rev-parse", "HEAD"]), stood);
            for name in ["by-hook", "refs/remotes/o/main", "refs/heads/moves"] {
                assert_eq!(shown(&["rev-parse", name]), merge.on(), "{name}");
            }
            assert_eq!(shown(&["for-each-ref", "refs/heads/goes"]), "");
            let leads = ["symbolic-ref", "refs/remotes/o/HEAD"];
            assert_eq!(shown(&leads), "refs/remotes/o/main");
            let read = |at: PathBuf| std::fs::read_to_string(at).unwrap();
            assert_eq!(read(store.join("lfs/new/text")), "kept\n");
            assert_eq!(read(own.join("a-cache")), "cached\n");
            assert_eq!(read(store.join("a-note")), "0\n1\n");
            assert!(read(store.join("info/exclude")).ends_with("out\n"));
            let object = read(store.join("object"));
            assert_eq!(shown(&["cat-file", "blob", object.trim()]), "of a hook");
        });
    }

    #[test]
    fn a_ref_that_somebody_moved_while_a_hook_did_is_named_and_stays() {
        each(|weave, hook, merge| {
            let store = weave.dir.join("a").display().to_string();
            let store = match merge.at == weave.member() {
                true => store,
                false => merge.at.0.display().to_string(),
            };
            merge.hook(
                hook,
                &format!(
                    "git tag by-hook; git tag -f tag HEAD\n\
                 (unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE; \
                 git -C '{store}' update-ref refs/tags/tag refs/x/two)"
                ),
            );
            let stood = git(&merge.at.0, &["rev-parse", "HEAD"]);
            let why = merge.write(weave).unwrap_err();
            assert!(
                why.contains("its hooks moved refs/tags/tag, which"),
                "{why}"
            );
            assert!(!why.contains("by-hook"), "{why}");
            let at = |of: &str| git(&merge.at.0, &["rev-parse", of]);
            assert_eq!(at("tag"), at("refs/x/two"));
            assert_eq!(at("by-hook"), merge.on());
            assert_eq!(at("HEAD"), stood);
        });
    }

    #[test]
    fn what_a_hook_does_to_the_branch_a_stash_or_the_config_is_named_and_changes_nothing() {
        let stashes = "echo x >> f; git add f; git stash push -q";
        let commits = "git commit -q --no-verify --allow-empty -m its-own";
        let refuses = format!("{stashes}; exit 1");
        let stashed = "left a stash, which is commit";
        for (way, script, expected) in [
            (0, commits, "its hooks moved refs/heads/main to"),
            (3, commits, "its hooks moved refs/heads/member to"),
            (4, commits, "its hooks moved HEAD to"),
            (5, commits, "its hooks moved HEAD to"),
            (1, "git checkout -q --detach", "its hooks moved HEAD to"),
            (2, "git config a.b c", "changed git's configuration"),
            (1, stashes, stashed),
            (2, &refuses, stashed),
        ] {
            by(&[WAYS[way]], |weave, hook, merge| {
                merge.hook(hook, script);
                let before = all_but_objects(weave);
                let why = merge.write(weave).unwrap_err();
                assert!(why.contains(expected), "{script}: {why}");
                assert_eq!(all_but_objects(weave), before, "{why}");
                if let Some((_, stash)) = why.split_once("which is commit ") {
                    let stash = stash.split(' ').next().unwrap();
                    let text = git(&merge.at.0, &["show", &format!("{stash}:f")]);
                    assert!(text.ends_with('x'), "{text}");
                }
            });
        }
    }

    /// In the order of lint-staged, which finds its backup in the list by its words.
    #[test]
    fn a_backup_that_a_hook_stashes_and_drops_leaves_the_stashes_as_they_were() {
        let backs_up = "
        git diff --name-only --cached --diff-filter=ACMR > /dev/null || exit 1
        made=$(git stash create); [ -n \"$made\" ] || exit 2
        git stash store --quiet --message 'automatic backup' $made || exit 3
        echo mended > theirs; git add theirs || exit 4
        git stash list | grep -q '^stash@{0}: automatic backup$' || exit 5
        git stash drop --quiet 'stash@{0}' || exit 6";
        each(|weave, hook, merge| {
            for earlier in 0..2 {
                let merge = if earlier == 0 { merge } else { &merge.again() };
                let at = &merge.at.0;
                let stashed = git(at, &["stash", "list", "--format=%gd %H %s"]);
                assert_eq!(stashed.lines().count(), earlier);
                merge.hook(hook, backs_up);
                merge.write(weave).unwrap();
                assert_eq!(git(at, &["show", "HEAD:theirs"]), "mended");
                assert_eq!(git(at, &["stash", "list", "--format=%gd %H %s"]), stashed);
                std::fs::write(at.join("theirs"), "a person's\n").unwrap();
                git(at, &["stash", "push", "-q"]);
            }
        });
    }

    /// A commit that only the branch's log leads to, and a folder that a link leads
    /// to: every file of the store is there after.
    #[test]
    fn nothing_goes_from_the_store_by_a_gc_in_a_hook_or_with_what_the_hook_was_shown() {
        each(|weave, hook, merge| {
            let at = &merge.at.0;
            git(
                at,
                &["commit", "-q", "--allow-empty", "-m", "only in the log"],
            );
            let logged = git(at, &["rev-parse", "HEAD"]);
            git(at, &["reset", "-q", "--hard", "HEAD~1"]);
            let store = weave.dir.join(if *merge.at.0 == weave.member().0 {
                "a"
            } else {
                "b"
            });
            let stood = below(&store);
            merge.hook(
                hook,
                "git gc -q --prune=now; git prune --expire=now; exit 0",
            );
            merge.write(weave).unwrap();
            assert_eq!(git(at, &["cat-file", "-t", &logged]), "commit");
            let stands = below(&store);
            let gone = stood.iter().filter(|file| !stands.contains(file));
            let gone: Vec<_> = gone
                .filter(|file| file.iter().all(|name| name != "reftable"))
                .collect();
            assert_eq!(gone, Vec::<&PathBuf>::new());
        });
    }

    #[test]
    fn a_setting_from_a_file_that_the_config_names_from_its_own_folder_holds_for_a_hook() {
        each(|weave, hook, merge| {
            let at = &merge.at.0;
            let common = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
            let shared = Path::new(&git(at, &common)).join("../shared");
            std::fs::write(shared, "[x]\n\tshared = yes\n").unwrap();
            git(at, &["config", "include.path", "../shared"]);
            merge.hook(hook, "[ \"$(git config x.shared)\" = yes ]");
            merge.write(weave).unwrap();
        });
    }
}
