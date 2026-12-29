//! A checkout on no branch, whose HEAD alone leads to its commit.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::plan::{Commit, HeadAt, NewCommit, PlannedTree};
    use crate::vcs::{TreeId, WriteBit};
    use crate::whose::change::{CheckoutAt, RefAt};

    fn made(storage: &[&str]) -> (tempfile::TempDir, Weave) {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), storage);
        alone(&weave.dir.join("b"));
        git(
            &weave.dir.join("b"),
            &["reset", "-q", "--hard", "refs/x/one"],
        );
        (dir, weave)
    }

    fn alone(at: &Path) {
        git(at, &["checkout", "-q", "--detach"]);
    }

    fn to_two(weave: &Weave) -> Plan {
        weave.plan(|draft| weave.brings_clone(draft, "b", "two", Otherwise::default()))
    }

    /// What HEAD's own file says: a branch or a commit.
    fn is_on(b: &Path) -> String {
        std::fs::read_to_string(b.join(".git/HEAD"))
            .unwrap()
            .trim()
            .to_owned()
    }

    #[test]
    fn heads_beside_a_branch_killed_anywhere_on_and_back_all_end_on_one_side() {
        storages(|template| {
            alone(&template.member().0);
            alone(&template.dir.join("b"));
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, LONE, dies);
                assert!(stopped > 20, "{stopped} effects");
                undone_everywhere(template, LONE, dies);
            }
        });
    }

    #[test]
    fn only_the_head_moves_and_its_log_says_who_moved_it() {
        for storage in crate::git::ref_storages() {
            let (_dir, weave) = made(storage);
            let b = weave.dir.join("b");
            let branches = || git(&b, &["for-each-ref", "refs/heads"]);
            let before = branches();
            let went = weave.writer().write(&to_two(&weave), &weave.typed("write"));
            let ended = went.this.unwrap().unwrap();
            assert_eq!(branches(), before);
            let status = git(&b, &["status", "--porcelain", "--branch"]);
            assert_eq!(status, "## HEAD (no branch)");
            let two = weave.commit("b", "two");
            assert_eq!(git(&b, &["rev-parse", "HEAD"]), two.as_str());
            let log = git(&b, &["log", "-g", "-1", "--format=%H %gs", "HEAD"]);
            assert_eq!(log, format!("{two} rwv write, {}", ended.id));
        }
    }

    #[test]
    fn a_commit_is_made_on_a_head_that_no_branch_has() {
        let (_dir, weave) = made(&[]);
        let b = weave.dir.join("b");
        let one = weave.commit("b", "one");
        let planner = |_: &Snapshot<'_>, mut draft: Draft<Commit>| {
            let tree = git(&b, &["rev-parse", "refs/x/two^{tree}"]);
            let new = draft.commit(NewCommit {
                store: weave.store("b"),
                parents: vec![one.clone().into()],
                message: "new".to_owned(),
                tree: PlannedTree {
                    planned: TreeId::from_object_name(&tree),
                    pins: Vec::new(),
                },
            });
            let head = HeadAt::Lone(weave.store("b"));
            draft.brings(CheckoutAt(b.clone()), head, new, WriteBit::Writable, &[]);
            Ok(Planned::Plan(draft))
        };
        let writer = weave.writer();
        let went = writer.write_planned(&planner, &weave.typed("commit"));
        assert!(matches!(went.this, Ok(Planned::Plan(Some(_)))));
        let shown = git(&b, &["log", "-1", "--format=%s %P"]);
        assert_eq!(shown, format!("new {one}"));
        assert_eq!(git(&b, &["status", "--porcelain"]), "");
    }

    /// Their deed is done before each effect in turn, as far as git lets them.
    #[test]
    fn a_head_that_somebody_moved_or_put_on_a_branch_is_refused_by_name_and_stays_theirs() {
        let deeds: [&[&str]; 2] = [
            &["switch", "-q", "-c", "theirs"],
            &["update-ref", "--no-deref", "HEAD", "refs/x/apart"],
        ];
        let (_dir, template) = made(&[]);
        for deed in deeds {
            let mut refused = 0;
            for moment in 0.. {
                let dir = crate::tempdir().unwrap();
                let weave = template.copied(&dir.path().join("weave"));
                let b = weave.dir.join("b");
                let plan = to_two(&weave);
                let (effects, done) = (Cell::new(0), Cell::new(None));
                let watch = Before(|_: &str| {
                    if effects.replace(effects.get() + 1) == moment {
                        let mut git = crate::test_env::command("git");
                        let out = git.args(deed).current_dir(&b).output().unwrap();
                        done.set(out.status.success().then(|| is_on(&b)));
                    }
                });
                let writer = weave.watched(&watch);
                let went = writer.write(&plan, &weave.typed("write")).this;
                if effects.get() <= moment {
                    break;
                }
                let Some(theirs) = done.take() else {
                    assert!(went.is_ok(), "before effect {moment}: {went:?}");
                    continue;
                };
                assert_eq!(is_on(&b), theirs, "before effect {moment}: {went:?}");
                let text = std::fs::read_to_string(b.join("f")).unwrap();
                assert_eq!(text, if went.is_ok() { "two" } else { "one" });
                if let Err(why) = went {
                    refused += 1;
                    let why = why.to_string();
                    let named =
                        why.contains("the HEAD of") || why.contains("cannot lock ref 'HEAD'");
                    assert!(named, "before effect {moment}: {why}");
                }
            }
            assert!(refused > 3, "{deed:?}: {refused}");
        }
    }

    #[test]
    fn a_head_put_on_a_branch_since_the_kill_keeps_its_files_with_it() {
        in_files(|template| {
            let b = template.dir.join("b");
            alone(&b);
            alone(&template.member().0);
            let b_is = |case: &Case| git(&case.weave.dir.join("b"), &["rev-parse", "HEAD"]);
            until_through(|n| {
                let dir = crate::tempdir().unwrap();
                let case = Case::of(template, dir.path(), LONE, Dies::Rwv);
                if !case.killed(Deed::Write, n) {
                    return false;
                }
                case.wait_for_git();
                let b = case.weave.dir.join("b");
                if b_is(&case) != case.weave.commit("b", "two").as_str() {
                    return true;
                }
                git(&b, &["switch", "-q", "-c", "theirs"]);
                let went = case.weave.next(&case.weave.writer());
                assert_eq!(is_on(&b), "ref: refs/heads/theirs", "effect {n}: {went:?}");
                let status = git(&b, &["status", "--porcelain"]);
                assert_eq!(status, "", "effect {n}: {went:?}");
                true
            });
        });
    }

    #[test]
    fn two_heads_of_one_store_move_in_one_go_where_git_can() {
        for storage in crate::git::ref_storages() {
            let (_dir, weave) = made(storage);
            let (a, member) = (weave.dir.join("a"), weave.member().0);
            alone(&a);
            alone(&member);
            let plan = weave.plan(|draft| {
                weave.sample(&[Kind::Checkout], draft);
                weave.brings_clone(draft, "a", "two", Otherwise::default());
            });
            let before = [&a, &member].map(|at| git(at, &["rev-parse", "HEAD"]));
            let went = weave.writer().write(&plan, &weave.typed("write")).this;
            let after = [&a, &member].map(|at| git(at, &["rev-parse", "HEAD"]));
            if weave.store("a").0.join("reftable").is_dir() {
                let why = went.unwrap_err().to_string();
                assert!(why.contains("only one checkout in one go"), "{why}");
                assert_eq!(after, before);
            } else {
                let id = went.unwrap().unwrap().id;
                let to = [("two", &a), ("after", &member)];
                for ((to, at), after) in to.into_iter().zip(after) {
                    assert_eq!(after, weave.commit("a", to).as_str());
                    let log = git(at, &["log", "-g", "-1", "--format=%gs", "HEAD"]);
                    assert!(log.contains(&id), "{log}");
                }
            }
            for at in [&a, &member] {
                assert_eq!(git(at, &["status", "--porcelain"]), "");
            }
        }
    }

    #[test]
    fn a_head_is_not_moved_without_the_files_it_leads() {
        let (_dir, weave) = made(&[]);
        let planned = crate::plan::planned::<CommitId>(&weave.writer().snapshot(), &|_, mut d| {
            let checkout = CheckoutAt(weave.dir.join("b"));
            let store = weave.store("b");
            d.moves(RefAt::Head { store, checkout }, None);
            Ok(Planned::Plan(d))
        });
        assert!(matches!(planned.unwrap(), Planned::Refused(why) if why.contains("the files")));
    }
}
