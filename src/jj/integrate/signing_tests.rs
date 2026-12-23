//! What is signed where git signs the commits made here, and how often the key
//! is used for it, beside git on the same repository.

use super::stops_beside_git_tests::jj_new;
use super::tests::{git, git_out, id, key};
use crate::jj::engine::Session;
use crate::jj::moved_elsewhere_tests::jj_command::{commit_at, jj, jj_workspace};
use crate::jj::JjVcs;
use crate::vcs::{
    Authorship, Checkout, CommitWhat, Conclude, DerivedContentPolicy, FileChange, Integrated,
    Integration, MergeOrder, MessageFrom, NewCommit, ProjectStore as _, Resumed, TreeFrom,
    Vcs as _, VcsError,
};
use jj_lib::object_id::ObjectId as _;
use pollster::FutureExt as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

/// Signs as gpg, gpgsm and ssh-keygen do for git and for jj, with no key: it
/// writes down the one it was asked for, and refuses once `allowed` were used.
const SIGNER: &str = r#"#!/bin/sh
here=$(dirname "$0")
touch "$here/uses"
if [ -e "$here/allowed" ] && [ "$(wc -l < "$here/uses")" -ge "$(cat "$here/allowed")" ]; then
  echo "the key was not touched" >&2
  exit 1
fi
file= last=
for arg; do
  [ "$last" = -f ] && file=$arg
  last=$arg
done
if [ -z "$file" ]; then
  cat > /dev/null
  echo "$last" >> "$here/uses"
  echo "[GNUPG:] SIG_CREATED D" >&2
  printf '%s\n' '-----BEGIN PGP SIGNATURE-----' '' x '-----END PGP SIGNATURE-----'
  exit 0
fi
echo "$(cat "$file")" >> "$here/uses"
sign() { printf '%s\n' '-----BEGIN SSH SIGNATURE-----' x '-----END SSH SIGNATURE-----'; }
if [ "$last" = git ]; then
  cat > /dev/null
  sign
else
  sign > "$last.sig"
fi
"#;

/// `topic` with four commits by two authors, whose second changes the line of
/// `f` that `main` changes; one repository for git and one for the engine.
struct Twins {
    _root: tempfile::TempDir,
    by_git: PathBuf,
    by_jj: PathBuf,
}

fn commit_by(author: &str, dir: &Path, path: &str, text: &str) {
    std::fs::write(dir.join(path), text).unwrap();
    git(dir, &["add", path]);
    let email = author.to_lowercase();
    let author = format!("--author={author} <{email}@example.com>");
    git(dir, &["commit", "-q", &author, "-m", text.trim()]);
}

fn signer(dir: &Path) -> PathBuf {
    dir.with_extension("signer")
}

fn uses(dir: &Path) -> Vec<String> {
    let uses = std::fs::read_to_string(signer(dir).join("uses")).unwrap_or_default();
    uses.lines().map(str::to_owned).collect()
}

fn allow(dir: &Path, uses: usize) {
    std::fs::write(signer(dir).join("allowed"), uses.to_string()).unwrap();
}

fn is_signed(dir: &Path, rev: &str) -> bool {
    git(dir, &["cat-file", "commit", rev]).contains("\ngpgsig ")
}

/// Each commit HEAD holds: its subject, its author, its files, and whether it
/// is signed.
fn history(dir: &Path) -> Vec<(String, bool)> {
    git(dir, &["log", "--topo-order", "--format=%H %s, %an, %T"])
        .lines()
        .map(|line| {
            let (id, said) = line.split_once(' ').unwrap();
            (said.to_owned(), is_signed(dir, id))
        })
        .collect()
}

impl Twins {
    fn new() -> Self {
        let root = crate::tempdir().unwrap();
        let [by_git, by_jj] = ["git", "jj"].map(|name| {
            let dir = root.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            git(&dir, &["init", "-q", "-b", "main"]);
            git(&dir, &["config", "user.name", "Me"]);
            git(&dir, &["config", "user.email", "me@example.com"]);
            commit_by("Me", &dir, "f", "base\n");
            git(&dir, &["switch", "-q", "-c", "topic"]);
            commit_by("Ann", &dir, "one", "one\n");
            commit_by("Me", &dir, "f", "two\n");
            commit_by("Ann", &dir, "three", "three\n");
            commit_by("Me", &dir, "four", "four\n");
            git(&dir, &["switch", "-q", "main"]);
            commit_by("Me", &dir, "f", "main\n");

            let program = signer(&dir).join("sign");
            std::fs::create_dir(signer(&dir)).unwrap();
            std::fs::write(&program, SIGNER).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            git(&dir, &["config", "commit.gpgSign", "true"]);
            for key in ["gpg.program", "gpg.x509.program", "gpg.ssh.program"] {
                git(&dir, &["config", key, program.to_str().unwrap()]);
            }
            dir
        });
        Self {
            _root: root,
            by_git,
            by_jj,
        }
    }

    fn open(&self) -> Checkout {
        JjVcs.open(&self.by_jj).unwrap()
    }

    fn integrate(&self, how: Integration) -> Result<Integrated, VcsError> {
        let checkout = self.open();
        checkout.integrate(&checkout.view().unwrap(), how)
    }

    fn replay_in_jj(&self) -> Result<Integrated, VcsError> {
        git(&self.by_jj, &["switch", "-q", "topic"]);
        self.integrate(Integration::Replay {
            onto: id(&self.by_jj, "main"),
            from: id(&self.by_jj, "main~1"),
            derived: DerivedContentPolicy::vcs_default(),
            key: key(),
        })
    }

    fn replay(&self) -> Result<Integrated, VcsError> {
        git_out(&self.by_git, &["rebase", "-q", "main", "topic"]);
        self.replay_in_jj()
    }

    fn merge(&self) -> Result<Integrated, VcsError> {
        git_out(&self.by_git, &["merge", "-q", "-m", "m", "topic"]);
        self.integrate(Integration::Merge {
            with: id(&self.by_jj, "topic"),
            order: MergeOrder::HeadFirst,
            message: "m".to_owned(),
            notes: Vec::new(),
            derived: DerivedContentPolicy::vcs_default(),
            conclude: Conclude::ByVcs,
            key: key(),
        })
    }

    fn copy(&self) -> Result<Integrated, VcsError> {
        git_out(&self.by_git, &["cherry-pick", "-x", "main..topic"]);
        let topic = ["topic~3", "topic~2", "topic~1", "topic"];
        self.integrate(Integration::Copy {
            commits: topic.map(|rev| id(&self.by_jj, rev)).to_vec(),
            mainline: None,
            conclude: Conclude::ByVcs,
            key: key(),
        })
    }

    fn resume(&self) -> Result<Integrated, VcsError> {
        let checkout = self.open();
        match checkout.resume(&checkout.view().unwrap())? {
            Resumed::Integration(integrated) => Ok(integrated),
            other => panic!("{other:?}"),
        }
    }

    fn assert_alike(&self, what: &str) {
        assert_eq!(history(&self.by_jj), history(&self.by_git), "{what}");
        assert_eq!(uses(&self.by_jj), uses(&self.by_git), "{what}");
    }
}

fn resolve(dir: &Path) {
    std::fs::write(dir.join("f"), "both\n").unwrap();
    git(dir, &["add", "f"]);
}

struct Stop {
    what: &'static str,
    start: fn(&Twins) -> Result<Integrated, VcsError>,
    goes_on: [&'static str; 2],
    /// The commits made by the stop, and by the end.
    makes: [usize; 2],
}

const STOPS: [Stop; 3] = [
    Stop {
        what: "replay",
        start: Twins::replay,
        goes_on: ["rebase", "--continue"],
        makes: [1, 4],
    },
    Stop {
        what: "merge",
        start: Twins::merge,
        goes_on: ["merge", "--continue"],
        makes: [0, 1],
    },
    Stop {
        what: "copy",
        start: Twins::copy,
        goes_on: ["cherry-pick", "--continue"],
        makes: [1, 4],
    },
];

#[test]
fn what_stopped_ends_signed_as_git_signs_it_whoever_goes_on() {
    for stop in STOPS {
        for by_git in [false, true] {
            let what = format!("{}, continued by git: {by_git}", stop.what);
            let twins = Twins::new();
            let stopped = (stop.start)(&twins).unwrap();
            assert!(matches!(stopped, Integrated::Stopped { .. }), "{what}");
            assert_eq!(uses(&twins.by_git).len(), stop.makes[0], "{what}");
            assert_eq!(uses(&twins.by_jj).len(), stop.makes[0], "{what}");

            std::fs::write(twins.by_jj.join("f"), "half\n").unwrap();
            drop(Session::open(&twins.by_jj).unwrap());
            assert_eq!(uses(&twins.by_jj).len(), stop.makes[0], "{what}: snapshot");

            for dir in [&twins.by_git, &twins.by_jj] {
                resolve(dir);
            }
            git(&twins.by_git, &stop.goes_on);
            if by_git {
                git(&twins.by_jj, &stop.goes_on);
            } else {
                let done = twins.resume().unwrap();
                assert!(matches!(done, Integrated::Done { .. }), "{what}: {done:?}");
            }
            twins.assert_alike(&what);
            assert_eq!(uses(&twins.by_jj).len(), stop.makes[1], "{what}");
            let signed = history(&twins.by_jj).iter().filter(|c| c.1).count();
            assert_eq!(signed, stop.makes[1], "{what}");
        }
    }
}

#[test]
fn a_resolution_a_jj_command_wrote_is_signed_as_the_branch_takes_it() {
    for stop in STOPS {
        let twins = Twins::new();
        (stop.start)(&twins).unwrap();
        resolve(&twins.by_git);
        git(&twins.by_git, &stop.goes_on);
        jj_new(&twins.by_jj, "f", Some("both\n"));

        let done = twins.resume().unwrap();

        let what = stop.what;
        assert!(matches!(done, Integrated::Done { .. }), "{what}: {done:?}");
        twins.assert_alike(what);
        assert_eq!(git(&twins.by_jj, &["status", "--porcelain"]), "", "{what}");
    }
}

#[test]
fn commits_a_jj_command_put_on_a_resolution_are_signed_with_it() {
    let twins = Twins::new();
    let dir = &twins.by_jj;
    twins.replay().unwrap();
    jj_new(dir, "f", Some("both\n"));
    let name = jj_workspace(dir).workspace_name().to_owned();
    let resolution = id(dir, "HEAD");
    jj(dir, |repo| {
        let below = commit_at(repo, resolution.as_str());
        let more = repo
            .new_commit(vec![below.id().clone()], below.tree())
            .set_description("more\n")
            .write()
            .block_on()
            .unwrap();
        let stands = repo
            .new_commit(vec![more.id().clone()], more.tree())
            .write()
            .block_on()
            .unwrap();
        repo.edit(name, &stands).block_on().unwrap();
    });

    let done = twins.resume().unwrap();

    assert!(matches!(done, Integrated::Done { .. }), "{done:?}");
    let subjects = git(dir, &["log", "--format=%s", "main..topic"]);
    assert_eq!(subjects, "four\nthree\nmore\ntwo\none");
    let unsigned: Vec<_> = history(dir).into_iter().filter(|c| !c.1).collect();
    assert_eq!(unsigned.len(), 2, "main and its base: {unsigned:?}");
    assert_eq!(uses(dir).len(), 5);
}

#[test]
fn a_commit_is_signed_once_and_a_snapshot_or_a_record_never() {
    let twins = Twins::new();
    let dir = &twins.by_jj;
    let checkout = twins.open();
    std::fs::write(dir.join("f"), "edited\n").unwrap();
    drop(Session::open(dir).unwrap());
    assert_eq!(uses(dir), [""; 0], "a snapshot");

    let seen = checkout.view().unwrap();
    checkout
        .commit(&seen, CommitWhat::AllEdits, "edited", &[], None)
        .unwrap();
    assert!(is_signed(dir, "HEAD"));
    assert_eq!(uses(dir).len(), 1, "a commit");

    let changes = [FileChange {
        path: "kept".to_owned(),
        content: Some(b"kept\n".to_vec()),
    }];
    let store = checkout.store();
    let record = JjVcs
        .write_records(store, &[], &changes, "a record")
        .unwrap();
    assert!(!is_signed(dir, record.as_str()));
    assert_eq!(uses(dir).len(), 1, "a record");

    let head = id(dir, "HEAD");
    let beside = store
        .write_commit(NewCommit {
            tree: TreeFrom::Changed {
                of: head.clone(),
                changes: &changes,
            },
            parents: vec![head],
            message: MessageFrom::New("a lock".to_owned()),
            authorship: Authorship::Now,
        })
        .unwrap();
    assert!(is_signed(dir, beside.as_str()));
    assert_eq!(uses(dir).len(), 2, "a commit no checkout made");
}

#[test]
fn the_key_is_the_one_git_uses() {
    const PUBLIC: &str = "ssh-ed25519 AAAA me";
    let literal = format!("key::{PUBLIC}");
    let command = format!("echo {literal}");
    let ssh = ("gpg.format", "ssh");
    let given: [(&[(&str, &str)], &str); 8] = [
        (&[], "Me <me@example.com>"),
        (&[("user.signingKey", "ABCD")], "ABCD"),
        (
            &[("gpg.format", "x509"), ("user.signingKey", "ABCD")],
            "ABCD",
        ),
        (&[("gpg.format", "x509")], "Me <me@example.com>"),
        (&[ssh, ("user.signingKey", &literal)], PUBLIC),
        (&[ssh, ("user.signingKey", PUBLIC)], PUBLIC),
        (&[ssh, ("user.signingKey", "key.pub")], PUBLIC),
        (&[ssh, ("gpg.ssh.defaultKeyCommand", &command)], PUBLIC),
    ];
    for (settings, key) in given {
        let twins = Twins::new();
        for dir in [&twins.by_git, &twins.by_jj] {
            for (name, value) in settings {
                git(dir, &["config", name, value]);
            }
            std::fs::write(dir.join("key.pub"), format!("{PUBLIC}\n")).unwrap();
            std::fs::write(dir.join("f"), "edited\n").unwrap();
        }
        git(&twins.by_git, &["commit", "-q", "-a", "-m", "edited"]);
        let checkout = twins.open();
        let seen = checkout.view().unwrap();
        checkout
            .commit(&seen, CommitWhat::AllEdits, "edited", &[], None)
            .unwrap();
        assert_eq!(uses(&twins.by_git), [key], "{settings:?}");
        assert_eq!(uses(&twins.by_jj), [key], "{settings:?}");
    }
}

fn stands(dir: &Path) -> [String; 4] {
    [
        git(dir, &["for-each-ref", "refs/heads"]),
        git(dir, &["rev-parse", "--symbolic-full-name", "HEAD"]),
        git(dir, &["status", "--porcelain"]),
        std::fs::read_to_string(dir.join("f")).unwrap(),
    ]
}

fn assert_says_why(refused: Result<impl std::fmt::Debug, VcsError>) {
    let said = refused.unwrap_err().to_string();
    assert!(said.contains("signed commit"), "{said}");
    assert!(said.contains("the key was not touched"), "{said}");
}

#[test]
fn a_replay_whose_key_refuses_moves_nothing_and_runs_once_it_does_not() {
    let twins = Twins::new();
    let dir = &twins.by_jj;
    git(dir, &["switch", "-q", "topic"]);
    let before = stands(dir);
    allow(dir, 0);

    assert_says_why(twins.replay_in_jj());

    assert_eq!(stands(dir), before);
    assert!(twins.open().view().unwrap().stopped.is_none());
    allow(dir, 99);
    let stopped = twins.replay().unwrap();
    assert!(matches!(stopped, Integrated::Stopped { .. }), "{stopped:?}");
}

/// The key refuses the resolution itself, or the commit after it.
#[test]
fn a_stop_whose_key_refuses_as_it_goes_on_keeps_the_resolution_and_goes_on_later() {
    for allowed in [1, 2] {
        let twins = Twins::new();
        let dir = &twins.by_jj;
        twins.replay().unwrap();
        for dir in [&twins.by_git, dir] {
            resolve(dir);
        }
        git(&twins.by_git, &["rebase", "--continue"]);
        let branches = git(dir, &["for-each-ref", "refs/heads"]);
        allow(dir, allowed);

        assert_says_why(twins.resume());

        assert_eq!(git(dir, &["for-each-ref", "refs/heads"]), branches);
        assert_eq!(git(dir, &["show", ":f"]), "both", "{allowed}");
        assert!(twins.open().view().unwrap().stopped.is_some(), "{allowed}");
        allow(dir, 99);
        let done = twins.resume().unwrap();
        assert!(matches!(done, Integrated::Done { .. }), "{done:?}");
        assert_eq!(history(dir), history(&twins.by_git), "{allowed}");
    }
}

#[test]
fn a_commit_whose_key_refuses_leaves_the_edits_uncommitted() {
    let twins = Twins::new();
    let dir = &twins.by_jj;
    std::fs::write(dir.join("f"), "edited\n").unwrap();
    let before = stands(dir);
    allow(dir, 0);

    let checkout = twins.open();
    let seen = checkout.view().unwrap();
    assert_says_why(checkout.commit(&seen, CommitWhat::AllEdits, "edited", &[], None));

    assert_eq!(stands(dir), before);
}
