//! Each `pin` finding `rwv doctor` reports names the `rwv` command that
//! repairs it. These tests take that command from doctor's own text, run it as
//! printed, and ask doctor again.

use std::path::{Path, PathBuf};

use crate::common;

use common::git_in;

const OWNED: &str = "github/o/owned";

struct Fixture {
    ws: common::PushWorkspace,
    repo: PathBuf,
    first: String,
}

fn fixture() -> Fixture {
    let ws = common::build_workspace("p", &[(OWNED, "owned")]);
    let repo = ws.workspace.join(OWNED);
    let first = git_in(&repo, &["rev-parse", "HEAD"]);
    Fixture { ws, repo, first }
}

impl Fixture {
    fn root(&self) -> &Path {
        &self.ws.workspace
    }

    fn project(&self) -> PathBuf {
        self.root().join("projects/p")
    }

    fn url(&self) -> String {
        common::file_url(&self.ws.manifest_bares[0].1)
    }

    fn commit(&self, file: &str) -> String {
        std::fs::write(self.repo.join(file), file).unwrap();
        git_in(&self.repo, &["add", file]);
        git_in(&self.repo, &["commit", "-qm", file]);
        git_in(&self.repo, &["rev-parse", "HEAD"])
    }

    fn lock_at(&self, version: &str) {
        common::fixture_lock(&self.project(), &[(OWNED, &self.url(), version)]);
        git_in(self.project(), &["add", "rwv.lock"]);
        git_in(self.project(), &["commit", "-qm", "lock"]);
    }

    fn doctor_text(&self) -> String {
        let out = common::rwv()
            .arg("doctor")
            .current_dir(self.root())
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn pin_sub_kinds(&self) -> Vec<String> {
        let out = common::rwv()
            .args(["doctor", "--json"])
            .current_dir(self.root())
            .output()
            .unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        doc["violations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["kind"] == "pin")
            .map(|v| v["sub_kind"].as_str().unwrap().to_owned())
            .collect()
    }

    fn pin_line(&self, sub_kind: &str) -> String {
        let text = self.doctor_text();
        text.lines()
            .find(|l| l.contains(&format!("pin/{sub_kind}]")))
            .unwrap_or_else(|| panic!("doctor reports no pin/{sub_kind}:\n{text}"))
            .to_owned()
    }

    fn advised(&self, sub_kind: &str, prefix: &str, fill: &[(&str, &str)]) -> String {
        let mut command = common::advised_command(&self.pin_line(sub_kind), prefix);
        for (placeholder, value) in fill {
            command = command.replace(placeholder, value);
        }
        command
    }

    fn run(&self, command: &str) {
        let out = common::run_advised(command, self.root());
        assert!(
            out.status.success(),
            "`{command}` failed:\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn push_commit_from_elsewhere(&self, file: &str) -> String {
        let other = self.root().parent().unwrap().join("other");
        git_in(
            self.root().parent().unwrap(),
            &[
                "clone",
                "-q",
                self.ws.manifest_bares[0].1.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        );
        std::fs::write(other.join(file), file).unwrap();
        git_in(&other, &["add", file]);
        git_in(
            &other,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                file,
            ],
        );
        git_in(&other, &["push", "-q", "origin", "main"]);
        git_in(&other, &["rev-parse", "HEAD"])
    }
}

/// A lock with no entry for a member: doctor's `member pin ... <rev> --commit`
/// with the placeholder filled gives the member its pin. Catches advice that
/// names a command which leaves the entry missing.
#[test]
fn pin_none_is_cleared_by_the_advised_member_pin() {
    let f = fixture();
    common::fixture_lock(&f.project(), &[]);
    git_in(f.project(), &["add", "rwv.lock"]);
    git_in(f.project(), &["commit", "-qm", "empty lock"]);
    assert_eq!(f.pin_sub_kinds(), ["none"]);

    let command = f.advised("none", "rwv member pin", &[("<rev>", &f.first)]);
    f.run(&command);

    assert_eq!(f.pin_sub_kinds(), Vec::<String>::new());
}

/// A pin that exists on the remote but was never fetched: the advised
/// `rwv fetch` brings it in. What remains is the checkout behind that pin,
/// which doctor reports under its own sub-kind. Catches a fetch that does not
/// reach the pin, leaving `unreachable`.
#[test]
fn pin_unreachable_is_cleared_by_the_advised_fetch() {
    let f = fixture();
    let second = f.push_commit_from_elsewhere("second");
    f.lock_at(&second);
    assert_eq!(f.pin_sub_kinds(), ["unreachable"]);

    let command = f.advised("unreachable", "rwv fetch", &[]);
    f.run(&command);

    assert_eq!(f.pin_sub_kinds(), ["behind"]);
}

/// A pin no remote holds: the advised `rwv member pin <repo> <rev>` with a
/// reachable commit replaces it. Catches a pin command that keeps the
/// unreachable entry.
#[test]
fn pin_unreachable_is_cleared_by_the_advised_member_pin() {
    let f = fixture();
    f.lock_at("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef");
    assert_eq!(f.pin_sub_kinds(), ["unreachable"]);

    let command = f.advised("unreachable", "rwv member pin", &[("<rev>", &f.first)]);
    f.run(&command);

    assert_eq!(f.pin_sub_kinds(), Vec::<String>::new());
}

/// A checkout behind its pin: the first advised verb, `rwv update`, moves the
/// checkout to the pin. Catches an update that leaves the checkout behind.
#[test]
fn pin_behind_is_cleared_by_the_advised_update() {
    let f = fixture();
    let second = f.commit("second");
    git_in(&f.repo, &["push", "-q", "origin", "main"]);
    f.lock_at(&second);
    git_in(&f.repo, &["reset", "-q", "--hard", &f.first]);
    assert!(f.pin_sub_kinds().contains(&"behind".to_owned()));

    let command = f.advised("behind", "rwv ", &[]);
    f.run(&command);

    assert_eq!(f.pin_sub_kinds(), Vec::<String>::new());
    assert_eq!(git_in(&f.repo, &["rev-parse", "HEAD"]), second);
}

/// Commits beyond the pin that a remote branch holds: `rwv lock --commit`
/// records them in the project branch. Catches a lock that keeps the older
/// pin, or one left uncommitted.
#[test]
fn pin_ahead_is_cleared_by_the_advised_lock() {
    let f = fixture();
    let second = f.commit("second");
    git_in(&f.repo, &["push", "-q", "origin", "main"]);
    assert_eq!(f.pin_sub_kinds(), ["ahead"]);

    let command = f.advised("ahead", "rwv lock", &[]);
    f.run(&command);

    assert_eq!(f.pin_sub_kinds(), Vec::<String>::new());
    let committed = git_in(f.project(), &["show", "HEAD:rwv.lock"]);
    assert!(
        committed.contains(&second),
        "the project branch records the pin:\n{committed}"
    );
}

/// Commits beyond the pin that nothing else holds: `rwv lock --commit`
/// records them in the project branch. Catches a lock that leaves them
/// unpinned, and advice that writes the lock without committing it, which
/// doctor alone cannot tell apart since it reads the lock on disk.
#[test]
fn pin_unpinned_is_cleared_by_the_advised_lock_commit() {
    let f = fixture();
    let second = f.commit("second");
    assert_eq!(f.pin_sub_kinds(), ["unpinned"]);

    let command = f.advised("unpinned", "rwv lock", &[]);
    f.run(&command);

    assert_eq!(f.pin_sub_kinds(), Vec::<String>::new());
    let committed = git_in(f.project(), &["show", "HEAD:rwv.lock"]);
    assert!(
        committed.contains(&second),
        "the project branch records the pin:\n{committed}"
    );
}

/// A checkout and a pin that each hold what the other lacks: the advised
/// `rwv member pin` with the checkout's commit for the placeholder settles
/// the pin on it. Catches a pin command that refuses or keeps the diverged
/// entry.
#[test]
fn pin_diverged_is_cleared_by_the_advised_member_pin() {
    let f = fixture();
    let second = f.commit("second");
    git_in(&f.repo, &["push", "-q", "origin", "main"]);
    f.lock_at(&second);
    git_in(&f.repo, &["reset", "-q", "--hard", &f.first]);
    let third = f.commit("third");
    assert!(f.pin_sub_kinds().contains(&"diverged".to_owned()));

    let command = f.advised(
        "diverged",
        "rwv member pin",
        &[("<rev>", &third), ("<id>", &third)],
    );
    f.run(&command);

    assert!(!f.pin_sub_kinds().contains(&"diverged".to_owned()));
}

/// A checkout behind its pin: the second advised verb, `rwv member pin`
/// with the checkout's commit already spelled out, pins the commit the
/// checkout is at. Catches advice that names any other commit.
#[test]
fn pin_behind_is_cleared_by_the_advised_member_pin() {
    let f = fixture();
    let second = f.commit("second");
    git_in(&f.repo, &["push", "-q", "origin", "main"]);
    f.lock_at(&second);
    git_in(&f.repo, &["reset", "-q", "--hard", &f.first]);
    assert!(f.pin_sub_kinds().contains(&"behind".to_owned()));

    let command = f.advised("behind", "rwv member pin", &[]);
    f.run(&command);

    assert_eq!(f.pin_sub_kinds(), Vec::<String>::new());
    assert_eq!(git_in(&f.repo, &["rev-parse", "HEAD"]), f.first);
    let lock = std::fs::read_to_string(f.project().join("rwv.lock")).unwrap();
    assert!(
        lock.contains(&f.first),
        "the lock pins the checkout:\n{lock}"
    );
}

/// A checkout and a pin that each hold what the other lacks: the second
/// advised verb takes the remote's branch, which holds the pin, and keeps the
/// checkout's own commit in a restore point. Catches advice naming a verb
/// that leaves a diverged checkout where it is, as a bare `rwv update` does.
#[test]
fn pin_diverged_is_cleared_by_the_advised_reset_to_upstream() {
    let f = fixture();
    let second = f.commit("second");
    git_in(&f.repo, &["push", "-q", "origin", "main"]);
    f.lock_at(&second);
    git_in(&f.repo, &["reset", "-q", "--hard", &f.first]);
    let third = f.commit("third");
    assert!(f.pin_sub_kinds().contains(&"diverged".to_owned()));

    let command = f.advised("diverged", "rwv update", &[]);
    f.run(&command);

    assert_eq!(f.pin_sub_kinds(), Vec::<String>::new());
    assert_eq!(git_in(&f.repo, &["rev-parse", "HEAD"]), second);
    let kept = git_in(
        &f.repo,
        &["for-each-ref", "--format=%(objectname)", "refs/rwv/"],
    );
    assert!(
        kept.lines().any(|tip| tip == third),
        "the checkout's own commit is kept in a restore point:\n{kept}"
    );
}

/// The same diverged checkout where the remote's branch has moved on past the
/// pin: the advised line takes that branch and pins it, so the checkout and
/// the pin meet at the remote's tip and doctor reports nothing, not the
/// checkout ahead of a pin left behind.
#[test]
fn pin_diverged_behind_a_moved_upstream_is_cleared_by_the_advised_reset_to_upstream() {
    let f = fixture();
    let second = f.commit("second");
    git_in(&f.repo, &["push", "-q", "origin", "main"]);
    f.lock_at(&second);
    let fourth = f.push_commit_from_elsewhere("fourth");
    git_in(&f.repo, &["fetch", "-q", "origin"]);
    git_in(&f.repo, &["reset", "-q", "--hard", &f.first]);
    let third = f.commit("third");
    assert!(f.pin_sub_kinds().contains(&"diverged".to_owned()));

    let command = f.advised("diverged", "rwv update", &[]);
    f.run(&command);

    assert_eq!(f.pin_sub_kinds(), Vec::<String>::new());
    assert_eq!(git_in(&f.repo, &["rev-parse", "HEAD"]), fourth);
    let committed = git_in(f.project(), &["show", "HEAD:rwv.lock"]);
    assert!(
        committed.contains(&fourth),
        "the project branch pins the remote's tip:\n{committed}"
    );
    let kept = git_in(
        &f.repo,
        &["for-each-ref", "--format=%(objectname)", "refs/rwv/"],
    );
    assert!(
        kept.lines().any(|tip| tip == third),
        "the checkout's own commit is kept in a restore point:\n{kept}"
    );
}

/// A commit in a feature workweave's member that nothing else holds: doctor
/// warns, naming `rwv land`, and the landing, run as printed in the
/// workweave, records the commit in the target's lock. Catches a land that
/// leaves the commit unpinned.
#[test]
fn pin_unpinned_in_a_feature_is_cleared_by_the_advised_land() {
    let f = fixture();
    common::rwv()
        .args(["workweave", "create", "feat"])
        .current_dir(f.root())
        .assert()
        .success();
    let seat = f
        .root()
        .parent()
        .unwrap()
        .join(".workweaves")
        .join("p--feat");
    let member = seat.join(OWNED);
    std::fs::write(member.join("feature"), "feature").unwrap();
    git_in(&member, &["add", "feature"]);
    git_in(&member, &["commit", "-qm", "feature"]);
    let feature = git_in(&member, &["rev-parse", "HEAD"]);

    let out = common::rwv()
        .arg("doctor")
        .current_dir(&seat)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let line = text
        .lines()
        .find(|l| l.contains("[warning: pin/unpinned]"))
        .unwrap_or_else(|| panic!("doctor warns of the unpinned commit:\n{text}"));
    let command = common::advised_command(line, "rwv land");
    let landed = common::run_advised(&command, &seat);
    assert!(
        landed.status.success(),
        "`{command}` failed:\n{}{}",
        String::from_utf8_lossy(&landed.stdout),
        String::from_utf8_lossy(&landed.stderr)
    );

    let committed = git_in(f.project(), &["show", "HEAD:rwv.lock"]);
    assert!(
        committed.contains(&feature),
        "the target's lock records the landed commit:\n{committed}"
    );
    let after = common::rwv()
        .arg("doctor")
        .current_dir(&seat)
        .output()
        .unwrap();
    assert!(
        !String::from_utf8_lossy(&after.stdout).contains("pin/unpinned"),
        "{}",
        String::from_utf8_lossy(&after.stdout)
    );
}
