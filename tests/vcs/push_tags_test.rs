//! The tags git sends along with a branch where `push.followTags` is on: `rwv push`
//! names each, before anything goes with `--dry-run`.

use super::fetch_moved_tag_test::{text, Weave, MEMBER, OTHER};
use super::tags_at_fetch_test::locked;
use crate::common::git_in as git;

/// A new commit in `weave`'s member, which the project's lock pins, each with an
/// annotated tag and none published.
fn with_a_release_to_push(follows: &str) -> Weave {
    let weave = locked();
    let member = weave.member();
    git(&member, &["commit", "-q", "--allow-empty", "-m", "work"]);
    git(&member, &["tag", "-a", "-m", "v1", "v1"]);
    git(&member, &["tag", "light"]);
    let locks = weave.rwv(&["lock", "--commit"]);
    assert!(locks.status.success(), "{}", text(&locks.stderr));
    let project = weave.root().join("projects/alpha");
    git(&project, &["tag", "-a", "-m", "p1", "p1"]);
    git(&member, &["config", "--global", "push.followTags", follows]);
    weave
}

#[test]
fn a_push_names_each_tag_it_published_and_a_dry_run_names_them_before() {
    let weave = with_a_release_to_push("true");

    let dry = weave.rwv(&["push", "--dry-run"]);

    let said = text(&dry.stdout) + &text(&dry.stderr);
    assert!(dry.status.success(), "{said}");
    for (repo, tag) in [(MEMBER, "v1"), ("projects/alpha", "p1")] {
        let line = format!("{repo}: would publish tag {tag}\n");
        assert!(said.contains(&line), "{line}: {said}");
    }
    assert!(!said.contains("light"), "{said}");
    assert_eq!(git(weave.bare(), &["tag"]), "");

    let out = weave.rwv(&["push"]);

    let said = text(&out.stdout) + &text(&out.stderr);
    assert!(out.status.success(), "{said}");
    for (repo, tag) in [(MEMBER, "v1"), ("projects/alpha", "p1")] {
        let line = format!("rwv push: {repo}: published tag {tag} on origin\n");
        assert!(said.contains(&line), "{line}: {said}");
    }
    assert_eq!(git(weave.bare(), &["tag"]), "v1");
}

#[test]
fn the_json_of_a_push_lists_the_tags_that_went_along() {
    let weave = with_a_release_to_push("true");

    let out = weave.rwv(&["push", "--json"]);

    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let outcomes = json["outcomes"].as_array().unwrap();
    let of = |path: &str| outcomes.iter().rfind(|o| o["path"] == path).unwrap();
    assert_eq!(of(MEMBER)["tags"], serde_json::json!(["v1"]));
    let project = of("projects/alpha");
    assert_eq!(project["kind"], "project-repo-pushed");
    assert_eq!(project["tags"], serde_json::json!(["p1"]));
    assert!(outcomes
        .iter()
        .all(|o| o["path"] != OTHER || o.get("tags").is_none()));
}

#[test]
fn a_push_sends_and_names_no_tag_where_none_is_to_follow() {
    let weave = with_a_release_to_push("false");

    for args in [&["push", "--dry-run"][..], &["push"], &["push", "--json"]] {
        let out = weave.rwv(args);

        let said = text(&out.stdout) + &text(&out.stderr);
        assert!(out.status.success(), "{said}");
        for word in ["publish tag", "published tag", "\"tags\""] {
            assert!(!said.contains(word), "{args:?}: {said}");
        }
    }
    assert_eq!(git(weave.bare(), &["tag"]), "");
}
