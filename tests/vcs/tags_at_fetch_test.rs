//! Which tags a verb that fetches brings, moves or deletes: `rwv fetch` those of
//! the remote, and no other verb any, whatever git's settings say. A pin that
//! only a tag of the remote names comes with its own id. A submodule gets new tags
//! with any of them, for one may be all that names the commit it stands on.

use super::fetch_moved_tag_test::{advance, text, Weave, MEMBER, OTHER};
use crate::common;
use std::path::Path;

/// Settings under which git's own pruning fetch takes a person's tags along, each
/// with its value.
const SETTINGS: [[&str; 2]; 3] = [
    ["fetch.pruneTags", "true"],
    ["remote.origin.pruneTags", "true"],
    ["remote.origin.fetch", "+refs/tags/*:refs/tags/*"],
];

const EVERY_OTHER_VERB: [&[&str]; 4] = [
    &["pull"],
    &["push"],
    &["update", "--remote"],
    &["restore-point", "prune"],
];

fn git(at: impl AsRef<Path>, args: &[&str]) -> String {
    common::git_in(at.as_ref(), args)
}

/// A commit on the branch the clone `at` stands on that is in no remote, held by
/// the annotated tag `tag` alone.
fn a_commit_only_a_tag_holds(at: &Path, tag: &str) -> String {
    git(at, &["commit", "-q", "--allow-empty", "-m", tag]);
    git(at, &["tag", "-a", "-m", tag, tag]);
    let commit = git(at, &["rev-parse", "HEAD"]);
    git(at, &["reset", "-q", "--hard", "HEAD~1"]);
    commit
}

fn tags(at: &Path) -> String {
    let listed = [
        "for-each-ref",
        "--format=%(refname) %(objectname)",
        "refs/tags",
    ];
    git(at, &listed)
}

/// The clone of `weave`'s member holds two tags of a person's, one of a name the
/// remote has at a commit of its own.
fn with_tags_of_ones_own(weave: &Weave) {
    a_commit_only_a_tag_holds(&weave.member(), "mine");
    a_commit_only_a_tag_holds(&weave.member(), "both");
    let there = advance(weave.bare(), "there");
    git(weave.bare(), &["tag", "both", &there]);
    git(weave.bare(), &["tag", "new", &there]);
}

fn sets(at: &Path, [key, value]: [&str; 2], globally: bool) {
    let scope = if globally { "--global" } else { "--local" };
    git(at, &["config", scope, "--add", key, value]);
}

#[test]
fn no_verb_but_fetch_brings_moves_or_deletes_a_tag_whatever_git_is_set_to() {
    for args in EVERY_OTHER_VERB {
        for (setting, globally) in SETTINGS.into_iter().zip([true, false, false]) {
            let weave = Weave::new();
            with_tags_of_ones_own(&weave);
            let before = tags(&weave.member());
            sets(&weave.member(), setting, globally);

            let out = weave.rwv(args);

            if globally {
                git(
                    weave.member(),
                    &["config", "--global", "--unset", setting[0]],
                );
            }
            let said = text(&out.stdout) + &text(&out.stderr);
            assert!(out.status.success(), "{args:?} {setting:?}: {said}");
            assert_eq!(
                tags(&weave.member()),
                before,
                "{args:?} {setting:?}: {said}"
            );
        }
    }
}

#[test]
fn a_fetch_names_each_tag_the_settings_prune_and_keeps_first_what_it_alone_held() {
    for setting in &SETTINGS[..2] {
        let weave = Weave::new();
        let member = weave.member();
        let mine = a_commit_only_a_tag_holds(&member, "mine");
        let tag = git(&member, &["rev-parse", "mine"]);
        git(&member, &["tag", "also", "mine"]);
        git(&member, &["tag", "named", "HEAD"]);
        let named = git(&member, &["rev-parse", "named"]);
        git(&member, &["tag", "tree", "HEAD^{tree}"]);
        sets(&member, *setting, false);

        let out = weave.rwv(&["fetch"]);

        let said = text(&out.stdout) + &text(&out.stderr);
        assert!(out.status.success(), "{said}");
        assert_eq!(git(&member, &["tag"]), "tree", "{said}");
        let line = format!("{MEMBER}: tag named pruned (was {})", &named[..12]);
        assert!(said.contains(&line), "{line}\n{said}");
        let line = format!("{MEMBER}: tag mine pruned (was {}", &tag[..12]);
        assert!(said.contains(&line), "{line}\n{said}");
        let points = "refs/rwv/backup/tags";
        let kept = git(
            &member,
            &["for-each-ref", "--format=%(refname:lstrip=3)", points],
        );
        assert!(
            said.contains(&format!("kept as restore point {kept})")),
            "{kept}\n{said}"
        );
        let at = git(&member, &["rev-parse", &format!("refs/rwv/backup/{kept}")]);
        assert_eq!(at, mine);
    }
}

#[test]
fn the_json_of_a_fetch_has_each_pruned_tag() {
    let weave = Weave::new();
    let mine = a_commit_only_a_tag_holds(&weave.member(), "mine");
    let tag = git(weave.member(), &["rev-parse", "mine"]);
    sets(&weave.member(), SETTINGS[0], false);

    let out = weave.rwv(&["fetch", "--json", "--repo", MEMBER]);

    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        json["repos"][0]["moved_tags"],
        serde_json::json!([{
            "tag": "mine",
            "from": tag,
            "move": "pruned",
            "held_by": [],
            "restore_point": format!("tags/mine/{}", &mine[..12]),
        }])
    );
}

#[test]
fn a_fetch_over_a_line_that_writes_tags_brings_them_and_leaves_those_of_ones_own() {
    let weave = Weave::new();
    with_tags_of_ones_own(&weave);
    let mine = git(weave.member(), &["rev-parse", "mine"]);
    sets(&weave.member(), SETTINGS[2], false);

    let out = weave.rwv(&["fetch"]);

    let said = text(&out.stdout) + &text(&out.stderr);
    assert!(out.status.success(), "{said}");
    assert_eq!(git(weave.member(), &["rev-parse", "mine"]), mine, "{said}");
    assert!(said.contains("tag both moved upstream, taken"), "{said}");
    assert_eq!(git(weave.member(), &["tag", "--list", "new"]), "new");
}

#[test]
fn a_fetch_that_moves_a_tag_of_ones_own_keeps_the_commit_it_alone_held() {
    let weave = Weave::new();
    with_tags_of_ones_own(&weave);
    let member = weave.member();
    let mine = git(&member, &["rev-parse", "both^{commit}"]);

    let out = weave.rwv(&["fetch"]);

    let said = text(&out.stdout) + &text(&out.stderr);
    assert!(out.status.success(), "{said}");
    let there = git(weave.bare(), &["rev-parse", "both"]);
    assert_eq!(git(&member, &["rev-parse", "both"]), there, "{said}");
    let point = format!("tags/both/{}", &mine[..12]);
    let line = format!("the old commit kept as restore point {point}");
    assert!(said.contains(&line), "{said}");
    let kept = format!("refs/rwv/backup/{point}");
    assert_eq!(git(&member, &["rev-parse", &kept]), mine);
}

/// `weave`'s member set to take every ref of its remote, two branches, a tag and
/// a restore point of its own in it.
fn under_a_line_that_writes_every_ref(weave: &Weave) -> std::path::PathBuf {
    let member = weave.member();
    git(&member, &["branch", "mine"]);
    a_commit_only_a_tag_holds(&member, "tagged");
    git(weave.bare(), &["branch", "both"]);
    git(&member, &["branch", "both", "tagged"]);
    git(
        &member,
        &["update-ref", "refs/rwv/backup/main/0123", "HEAD"],
    );
    let all = ["config", "remote.origin.fetch", "+refs/*:refs/*"];
    git(&member, &all);
    member
}

#[test]
fn a_fetch_line_that_writes_every_ref_takes_nothing_of_rwvs_own_and_what_goes_is_named() {
    for args in [&["fetch"][..], &["pull"]] {
        let weave = Weave::new();
        let member = under_a_line_that_writes_every_ref(&weave);
        git(&member, &["checkout", "-q", "--detach"]);
        let own = ["for-each-ref", "refs/rwv/backup", "refs/tags"];
        let before = git(&member, &own);
        let was = git(&member, &["rev-parse", "mine"]);

        let out = weave.rwv(args);

        let said = text(&out.stdout) + &text(&out.stderr);
        assert_eq!(git(&member, &own), before, "{args:?}: {said}");
        assert_eq!(git(&member, &["branch", "--list", "mine"]), "", "{said}");
        let line = format!("branch mine is gone (was {})", &was[..12]);
        assert!(said.contains(&line), "{args:?}: {said}");
        assert!(said.contains("branch both moved from"), "{args:?}: {said}");
    }
}

#[test]
fn a_fetch_line_that_writes_every_ref_is_refused_by_git_where_a_checkout_is_on_a_branch() {
    let weave = Weave::new();
    let member = under_a_line_that_writes_every_ref(&weave);
    let before = git(&member, &["for-each-ref"]);

    let out = weave.rwv(&["fetch"]);

    let said = text(&out.stdout) + &text(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains(&format!("{MEMBER}: unconfirmed")), "{said}");
    assert!(said.contains("refusing to fetch into branch"), "{said}");
    assert_eq!(git(&member, &["for-each-ref"]), before);
}

/// A weave whose project's lock pins each member where it stands, pushed.
pub(super) fn locked() -> Weave {
    let weave = Weave::new();
    let locks = weave.rwv(&["lock", "--commit"]);
    assert!(locks.status.success(), "{}", text(&locks.stderr));
    let project = weave.root().join("projects/alpha");
    git(project, &["push", "-q", "origin", "HEAD:main"]);
    weave
}

/// A member with the submodule `in` of the library `inner.git`, both pushed.
struct WithSubmodule {
    weave: Weave,
    library: std::path::PathBuf,
    sub: std::path::PathBuf,
}

impl WithSubmodule {
    fn new() -> Self {
        let weave = locked();
        let library = weave.root().with_file_name("inner.git");
        common::init_bare_repo_with_commit(&library);
        let member = weave.member();
        let allow = ["config", "--global", "protocol.file.allow", "always"];
        git(&member, &allow);
        let from = library.to_str().unwrap();
        git(&member, &["submodule", "--quiet", "add", from, "in"]);
        git(&member, &["commit", "-qm", "a submodule"]);
        git(&member, &["push", "-q", "origin", "HEAD:main"]);
        let sub = member.join("in");
        git(&sub, &["checkout", "-q", "--detach"]);
        for [key, value] in [["user.name", "T"], ["user.email", "t@t"]] {
            git(&sub, &["config", key, value]);
        }
        Self {
            weave,
            library,
            sub,
        }
    }

    fn head(&self) -> String {
        git(&self.sub, &["rev-parse", "HEAD"])
    }

    /// Someone else has the member record `commit` for the submodule, and the
    /// project pin that commit of the member's.
    fn someone_records(&self, commit: &str) {
        let recorded = [
            "update-index",
            "--cacheinfo",
            &format!("160000,{commit},in"),
        ];
        let (moved, _) = commits_as_another(&self.weave, self.weave.bare(), "work", |at| {
            git(at, &recorded);
        });
        let from = self.weave.ws.project_bare.as_path();
        commits_as_another(&self.weave, from, "project-work", |at| {
            let lock = std::fs::read_to_string(at.join("rwv.lock")).unwrap();
            let mut lock: serde_json::Value = serde_json::from_str(&lock).unwrap();
            let pin = &mut lock["repositories"][MEMBER]["version"];
            assert!(pin.is_string(), "{lock}");
            *pin = moved.clone().into();
            let lock = serde_json::to_string_pretty(&lock).unwrap() + "\n";
            // raw lock bytes: the committed lock with one pin set by another person,
            // whose clone no rwv works in.
            std::fs::write(at.join("rwv.lock"), lock).unwrap();
            git(at, &["add", "rwv.lock"]);
        });
    }

    fn pulls(&self) -> String {
        let out = self.weave.rwv(&["pull"]);
        let said = text(&out.stdout) + &text(&out.stderr);
        assert!(out.status.success(), "{said}");
        said
    }

    fn pulls_and_leaves_it(&self) -> String {
        let out = self.weave.rwv(&["pull"]);
        let said = text(&out.stdout) + &text(&out.stderr);
        assert_eq!(out.status.code(), Some(3), "{said}");
        said
    }
}

/// A commit with what `makes` stages, pushed to `main` of `bare` from a clone
/// named `name`, with that clone.
fn commits_as_another(
    weave: &Weave,
    bare: &Path,
    name: &str,
    makes: impl FnOnce(&Path),
) -> (String, std::path::PathBuf) {
    let work = weave.root().with_file_name(name);
    if !work.exists() {
        let to = work.to_str().unwrap();
        git(weave.root(), &["clone", "-q", bare.to_str().unwrap(), to]);
        for [key, value] in [["user.name", "T"], ["user.email", "t@t"]] {
            git(&work, &["config", key, value]);
        }
    }
    makes(&work);
    git(&work, &["commit", "-qm", "another's"]);
    git(&work, &["push", "-q", "origin", "HEAD:main"]);
    (git(&work, &["rev-parse", "HEAD"]), work)
}

/// A commit in the bare repo `library` that is on no branch, the tag `tag` on it.
fn release(library: &Path, tag: &str) -> String {
    let who = ["-c", "user.name=T", "-c", "user.email=t@t"];
    let commit = ["commit-tree", "-p", "main", "-m", tag, "main^{tree}"];
    let release = git(library, &[&who[..], &commit].concat());
    git(library, &["tag", tag, &release]);
    release
}

#[test]
fn a_submodule_gets_its_new_commit_and_new_tags_and_no_verb_moves_or_deletes_one_there() {
    for verb in ["fetch", "pull"] {
        for setting in SETTINGS {
            let with = WithSubmodule::new();
            let (sub, library) = (&with.sub, &with.library);
            git(sub, &["tag", "moves"]);
            git(sub, &["push", "-q", "origin", "moves"]);
            git(sub, &["tag", "mine"]);
            let before = tags(sub);
            let next = advance(library, "inner");
            git(library, &["tag", "-f", "moves", &next]);
            git(library, &["tag", "new", &next]);
            with.someone_records(&next);
            for at in [&with.weave.member(), sub] {
                sets(at, setting, false);
                sets(at, ["fetch.prune", "true"], false);
            }

            let out = with.weave.rwv(&[verb]);

            let said = text(&out.stdout) + &text(&out.stderr);
            let case = format!("{verb} {setting:?}: {said}");
            assert!(out.status.success(), "{case}");
            assert!(!said.contains("unconfirmed"), "{case}");
            git(sub, &["cat-file", "-e", &next]);
            let after = tags(sub);
            for tag in before.lines() {
                assert!(after.lines().any(|now| now == tag), "{tag}: {after} {case}");
            }
            if setting[0] != "remote.origin.fetch" {
                assert!(after.contains(&format!("refs/tags/new {next}")), "{case}");
            }
        }
    }
}

#[test]
fn a_submodule_moves_on_from_a_release_that_only_a_tag_of_its_library_names() {
    let with = WithSubmodule::new();
    let released = release(&with.library, "v1");
    with.someone_records(&released);
    let said = with.pulls();
    assert_eq!(with.head(), released, "{said}");
    let next = advance(&with.library, "inner");
    with.someone_records(&next);

    let said = with.pulls();

    assert_eq!(with.head(), next, "{said}");
    assert_eq!(git(with.weave.member(), &["tag"]), "");
}

#[test]
fn a_submodule_stays_on_a_release_where_the_name_of_its_tag_is_another_of_a_persons() {
    let with = WithSubmodule::new();
    let of_a_person = with.head();
    git(&with.sub, &["tag", "v1"]);
    let released = release(&with.library, "v1");
    with.someone_records(&released);
    let said = with.pulls();
    assert_eq!(with.head(), released, "{said}");
    let next = advance(&with.library, "inner");
    with.someone_records(&next);

    let said = with.pulls_and_leaves_it();

    assert_eq!(with.head(), released, "{said}");
    assert!(
        said.contains(&format!("branch <branch> {released}")),
        "{said}"
    );
    assert_eq!(git(&with.sub, &["rev-parse", "v1"]), of_a_person);
}

#[test]
fn a_submodule_stays_on_a_commit_its_member_records_and_its_library_never_got() {
    let with = WithSubmodule::new();
    git(
        &with.sub,
        &["commit", "-q", "--allow-empty", "-m", "never pushed"],
    );
    let made = with.head();
    let member = with.weave.member();
    git(&member, &["commit", "-qam", "records it"]);
    git(&member, &["push", "-q", "origin", "HEAD:main"]);
    let next = advance(&with.library, "inner");
    with.someone_records(&next);

    let said = with.pulls_and_leaves_it();

    assert_eq!(with.head(), made, "{said}");
    assert!(said.contains(&format!("branch <branch> {made}")), "{said}");
}

/// Has the project pin the member at a commit only the tag `rel` of its remote
/// names, and the other member at its remote's new tip.
fn pins_a_tagged_commit(weave: &Weave, also_here: bool) -> (String, String) {
    let member = weave.member();
    let was = git(&member, &["rev-parse", "HEAD"]);
    let tagged = a_commit_only_a_tag_holds(&member, "rel");
    git(&member, &["push", "-q", "origin", "rel"]);
    git(&member, &["tag", "-d", "rel"]);
    git(&member, &["reflog", "expire", "--expire=now", "--all"]);
    git(&member, &["gc", "-q", "--prune=now"]);
    let other = weave.root().join(OTHER);
    let was_there = git(&other, &["rev-parse", "HEAD"]);
    let there = advance(&weave.ws.manifest_bares[1].1, "there");

    let project = weave.root().join("projects/alpha");
    let work = weave.root().with_file_name("project-work");
    let from = weave.ws.project_bare.to_str().unwrap();
    git(weave.root(), &["clone", "-q", from, work.to_str().unwrap()]);
    for [key, value] in [["user.name", "T"], ["user.email", "t@t"]] {
        git(&work, &["config", key, value]);
    }
    let lock = std::fs::read_to_string(work.join("rwv.lock")).unwrap();
    let lock = lock
        .replacen(&was, &tagged, 1)
        .replacen(&was_there, &there, 1);
    let lock_of = |text: &str| text.contains(&tagged) && text.contains(&there);
    assert!(lock_of(&lock), "{lock}");
    // raw lock bytes: the committed lock with two pins set by another person, whose
    // clone no rwv works in.
    std::fs::write(work.join("rwv.lock"), lock).unwrap();
    git(&work, &["commit", "-qam", "pins a release"]);
    git(&work, &["push", "-q", "origin", "HEAD:main"]);
    if also_here {
        git(&project, &["pull", "-q", "--ff-only"]);
    }
    (tagged, there)
}

#[test]
fn a_pull_brings_a_pin_only_a_tag_names_and_not_the_tag_whether_the_project_moved_or_not() {
    for also_here in [false, true] {
        let weave = locked();
        let (tagged, there) = pins_a_tagged_commit(&weave, also_here);

        let out = weave.rwv(&["pull", "--json"]);

        assert!(out.status.success(), "{}", text(&out.stderr));
        assert_eq!(git(weave.member(), &["rev-parse", "HEAD"]), tagged);
        assert_eq!(git(weave.member(), &["tag"]), "");
        assert_eq!(git(weave.root().join(OTHER), &["rev-parse", "HEAD"]), there);
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let fetched = json["fetched"].as_array().unwrap();
        let of_member: Vec<_> = fetched.iter().filter(|r| r["path"] == MEMBER).collect();
        let [record] = of_member[..] else {
            panic!("one record per member: {fetched:?}");
        };
        assert_eq!(record["status"], "fetched");
        assert_eq!(record["moved_tags"], serde_json::json!([]));
    }
}

/// A pin the remote does not give by its id leaves its member and no other.
#[test]
fn a_pin_that_does_not_come_leaves_its_member_named_and_the_others_aligned() {
    for (verb, also_here) in [("pull", false), ("pull", true), ("update", true)] {
        for in_a_workweave in [false, true] {
            let weave = locked();
            let at = match in_a_workweave {
                true => workweave(&weave),
                false => weave.root().to_owned(),
            };
            let (tagged, there) = pins_a_tagged_commit(&weave, also_here);
            if in_a_workweave && also_here {
                let project = at.join("projects/alpha");
                git(&project, &["merge", "-q", "--ff-only", "main"]);
            }
            let other = weave.root().join(OTHER);
            git(&other, &["fetch", "-q", "origin"]);
            git(weave.member(), &["config", "protocol.version", "0"]);

            let out = rwv_at(&at, &[verb, "--json"]);

            let said = text(&out.stderr);
            let case = format!("{verb} {also_here} {in_a_workweave}: {said}");
            assert_eq!(out.status.code(), Some(3), "{case}");
            let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            let left = &json["judged"][0];
            assert_eq!(left["path"], MEMBER, "{case}");
            assert_eq!(left["axis"], "pin", "{case}");
            assert_eq!(left["state"], "unreachable", "{case}");
            assert!(
                left["choices"].to_string().contains("\"rwv fetch\""),
                "{left}"
            );
            let asks = verb == "pull" || in_a_workweave;
            assert_eq!(said.contains("unadvertised object"), asks, "{case}");
            let repair = format!("`rwv member pin {MEMBER} ");
            assert_eq!(said.contains(&repair), asks, "{case}");
            for record in json["fetched"].as_array().into_iter().flatten() {
                assert_eq!(record["status"], "fetched", "{case}");
            }
            assert_eq!(git(at.join(OTHER), &["rev-parse", "HEAD"]), there, "{case}");

            let fetched = rwv_at(&at, &["fetch"]);
            assert!(fetched.status.success(), "{}", text(&fetched.stderr));
            let updated = rwv_at(&at, &["update"]);
            assert!(updated.status.success(), "{}", text(&updated.stderr));
            assert_eq!(
                git(at.join(MEMBER), &["rev-parse", "HEAD"]),
                tagged,
                "{case}"
            );
        }
    }
}

#[test]
fn an_update_in_a_workweave_brings_a_pin_only_a_tag_names_and_not_the_tag() {
    let weave = locked();
    let seat = workweave(&weave);
    let (tagged, _) = pins_a_tagged_commit(&weave, true);
    git(
        seat.join("projects/alpha"),
        &["merge", "-q", "--ff-only", "main"],
    );

    let out = rwv_at(&seat, &["update"]);

    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(git(weave.member(), &["tag"]), "");
    assert_eq!(git(seat.join(MEMBER), &["rev-parse", "HEAD"]), tagged);
}

fn rwv_at(at: &Path, args: &[&str]) -> std::process::Output {
    let mut rwv = common::rwv();
    rwv.args(args).current_dir(at).output().unwrap()
}

/// A workweave of `weave`'s project, which takes in from its remote.
fn workweave(weave: &Weave) -> std::path::PathBuf {
    let made = weave.rwv(&["workweave", "create", "feat"]);
    assert!(made.status.success(), "{}", text(&made.stderr));
    let listed = text(&weave.rwv(&["workweave", "list"]).stdout);
    let seat = listed
        .split_whitespace()
        .find(|word| Path::new(word).is_dir());
    let seat = Path::new(seat.unwrap_or_else(|| panic!("{listed}"))).to_owned();
    let upstream = ["branch", "-q", "--set-upstream-to=origin/main"];
    git(seat.join("projects/alpha"), &upstream);
    seat
}
