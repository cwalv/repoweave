//! What a person left in a workweave, at every place there is one.
//!
//! The places are the directories of a real workweave, walked. Each falls to
//! one [`Kind`]; one that falls to none fails, so a directory a later release
//! makes has to be given its answer here. A removal refuses and names the
//! thing, or takes it for a [`Reason`] a person would accept.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Output;

use repoweave::symlink::LinkTarget;

use crate::common::{self, cli};

const LIB: &str = "local/owner/lib";
const EXTRA: &str = "local/owner/extra";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Thing {
    File,
    FolderWithAFile,
    IgnoredFile,
    EmptyFolder,
    LinkLeadingOut,
    CloneWithAStash,
    CloneInAnIgnoredFolder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Root,
    AboveACheckout,
    InTheMember,
    InTheProject,
    HoldsWhatRwvLinked,
    CopiedFromThePrimary,
    DeclaredDisposable,
    MadeByATool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reason {
    ItsRepositoryIgnoresIt,
    ItIsEmpty,
    AToolMakesTheFolderAgain,
    TheProjectSaysItMayGo,
}

fn is_in(place: &Path, dir: &str) -> bool {
    let place = place.to_str().unwrap().replace('\\', "/");
    place == dir || place.starts_with(&format!("{dir}/"))
}

fn kind(project: &str, place: &Path) -> Option<Kind> {
    let within = |dir: &str| is_in(place, dir);
    let project = format!("projects/{project}");
    Some(match place.to_str()? {
        "" => Kind::Root,
        "local" | "local/owner" | "projects" | "projects/team" => Kind::AboveACheckout,
        ".cargo" | ".tool" => Kind::HoldsWhatRwvLinked,
        "seed" => Kind::CopiedFromThePrimary,
        "scratch" => Kind::DeclaredDisposable,
        "target" => Kind::MadeByATool,
        _ if within(&project) => Kind::InTheProject,
        _ if within(LIB) || within(EXTRA) => Kind::InTheMember,
        _ => return None,
    })
}

fn may_go(kind: Kind, thing: Thing) -> Option<Reason> {
    match (kind, thing) {
        (Kind::CopiedFromThePrimary, _) => None,
        // It stands as deep as a member's checkout, and is judged as one.
        (Kind::DeclaredDisposable, Thing::CloneInAnIgnoredFolder) => None,
        (_, Thing::EmptyFolder) => Some(Reason::ItIsEmpty),
        (Kind::DeclaredDisposable, _) => Some(Reason::TheProjectSaysItMayGo),
        (Kind::MadeByATool, _) => Some(Reason::AToolMakesTheFolderAgain),
        (Kind::InTheMember | Kind::InTheProject, Thing::IgnoredFile) => {
            Some(Reason::ItsRepositoryIgnoresIt)
        }
        _ => None,
    }
}

struct Weave {
    tmp: tempfile::TempDir,
    root: PathBuf,
    project: &'static str,
}

fn succeed(dir: &Path, args: &[&str]) {
    cli::succeed(args, dir);
}

fn commit_all(repo: &Path, message: &str) {
    common::git_in(repo, &["add", "-A"]);
    if !common::git_in(repo, &["status", "--porcelain"]).is_empty() {
        common::commit_staged(repo, message);
    }
}

impl Weave {
    /// Every part of a workweave a project can ask for: a cargo member with a config file rwv links, a surfaced
    /// file in a directory of its own, a copy, a link and a disposable path.
    fn new(project_name: &'static str) -> Weave {
        let tmp = common::tempdir().unwrap();
        let root = tmp.path().join("ws");
        let project = root.join("projects").join(project_name);
        std::fs::create_dir_all(&project).unwrap();
        let mut manifest = String::from("history = \"linear\"\n");
        for name in ["lib", "extra"] {
            let upstream = tmp.path().join("upstream").join(name);
            std::fs::create_dir_all(upstream.join("src")).unwrap();
            common::git_in(&upstream, &["init", "-b", "main"]);
            std::fs::write(upstream.join("src/lib.rs"), "").unwrap();
            std::fs::write(upstream.join(".gitignore"), "*.log\ncache/\n").unwrap();
            std::fs::write(
                upstream.join("Cargo.toml"),
                format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
            )
            .unwrap();
            commit_all(&upstream, "initial");
            let url = common::file_url(&upstream);
            let at = format!("local/owner/{name}");
            let clone = common::under(&root, &at);
            common::git_in(tmp.path(), &["clone", "-q", &url, clone.to_str().unwrap()]);
            manifest.push_str(&format!(
                "[repositories.\"{at}\"]\ntype = \"git\"\nurl = \"{url}\"\nbranch = \"main\"\nrole = \"owned\"\n"
            ));
        }
        manifest.push_str(
            "[workweave]\nlink = [\"shared\"]\ncopy = [\"seed\"]\ndisposable = [\"scratch\"]\n\
             [integrations.cargo-workspace]\npatch-surface = \"cargo-config\"\nrustc-wrapper = \"true\"\n\
             [integrations.static-files]\nenabled = true\nfiles = [\".tool/a.md\"]\n",
        );
        for (dir, file) in [("shared", "blob"), ("seed", "a")] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join(file), "1\n").unwrap();
        }
        std::fs::create_dir_all(project.join(".tool")).unwrap();
        std::fs::write(project.join(".tool/a.md"), "a\n").unwrap();
        std::fs::write(
            project.join(".gitignore"),
            "*.code-workspace\ngita/\n*.log\ncache/\n",
        )
        .unwrap();
        std::fs::write(project.join("rwv.toml"), manifest).unwrap();
        common::git_in(&project, &["init", "-b", "main"]);
        common::record_trunk(&project);
        common::set_up_lock_driver(&project);
        std::fs::write(root.join(".rwv-active"), format!("{project_name}\n")).unwrap();
        common::pin_every_member(&root);
        commit_all(&project, "initial");
        let _ = cli::run(&["doctor", "--fix"], &root);
        commit_all(&project, "managed files");
        Weave {
            tmp,
            root,
            project: project_name,
        }
    }

    fn seat(&self, name: &str) -> PathBuf {
        succeed(
            &self.root,
            &[
                "workweave",
                "create",
                "--project",
                self.project,
                name,
                "--no-materialize",
            ],
        );
        let seats = self.tmp.path().join(".workweaves");
        let seat = std::fs::read_dir(&seats)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .find(|path| path.to_string_lossy().ends_with(&format!("--{name}")))
            .expect("the seat was made");
        for dir in ["target/debug", "scratch"] {
            std::fs::create_dir_all(seat.join(dir)).unwrap();
        }
        std::fs::write(seat.join("target/debug/out"), "x\n").unwrap();
        seat
    }

    /// Leaves `thing` in `dir` and returns what must not be lost: a path that
    /// exists while the thing does.
    fn leave(&self, thing: Thing, dir: &Path) -> PathBuf {
        let clone = |at: PathBuf| {
            let url = common::file_url(self.tmp.path().join("upstream/lib"));
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            common::git_in(
                self.tmp.path(),
                &["clone", "-q", &url, at.to_str().unwrap()],
            );
            std::fs::write(at.join("src/lib.rs"), "// set aside\n").unwrap();
            common::git_in(&at, &["stash", "-q"]);
            at
        };
        match thing {
            Thing::File => {
                let at = dir.join("brief.md");
                std::fs::write(&at, "mine\n").unwrap();
                at
            }
            Thing::FolderWithAFile => {
                let at = dir.join("notes");
                std::fs::create_dir_all(&at).unwrap();
                std::fs::write(at.join("brief.md"), "mine\n").unwrap();
                at
            }
            Thing::IgnoredFile => {
                let at = dir.join("brief.log");
                std::fs::write(&at, "mine\n").unwrap();
                at
            }
            Thing::EmptyFolder => {
                let at = dir.join("empty");
                std::fs::create_dir_all(&at).unwrap();
                at
            }
            Thing::LinkLeadingOut => {
                let out = self.tmp.path().join("elsewhere");
                std::fs::create_dir_all(&out).unwrap();
                std::fs::write(out.join("kept"), "kept\n").unwrap();
                let at = dir.join("way-out");
                repoweave::symlink::create(&out, &at, LinkTarget::Directory).unwrap();
                at
            }
            Thing::CloneWithAStash => clone(dir.join("clone")),
            Thing::CloneInAnIgnoredFolder => clone(dir.join("cache/clone")),
        }
    }
}

/// Every directory of `seat`, as a path from it: not into git's own
/// directories, nor into one a tool fills.
fn places(seat: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(place) = pending.pop() {
        if place != Path::new("target") {
            for entry in std::fs::read_dir(seat.join(&place)).unwrap().flatten() {
                if entry.file_type().unwrap().is_dir() && entry.file_name() != ".git" {
                    pending.push(place.join(entry.file_name()));
                }
            }
        }
        found.push(place);
    }
    found.sort();
    found
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verb {
    Delete,
    Retire,
}

impl Verb {
    /// `rwv land` refuses in a project of two path components.
    fn project(self) -> &'static str {
        match self {
            Verb::Delete => "team/app",
            Verb::Retire => "app",
        }
    }

    fn run(self, weave: &Weave, seat: &Path, name: &str) -> Output {
        match self {
            Verb::Delete => cli::run(
                &["workweave", "delete", name, "--project", weave.project],
                &weave.root,
            ),
            Verb::Retire => cli::run(&["land", "--retire"], seat),
        }
    }
}

/// The last command `said` prints that lets something go.
fn offered(said: &str) -> Option<&str> {
    said.split('`')
        .skip(1)
        .step_by(2)
        .filter(|span| span.starts_with("rwv ") && span.contains(" --discard-"))
        .last()
}

fn sweep(verb: Verb, thing: Thing) {
    let weave = Weave::new(verb.project());
    let first = weave.seat("walked");
    let mut wrong = Vec::new();
    let mut kinds: BTreeMap<Kind, usize> = BTreeMap::new();
    for (n, place) in places(&first).iter().enumerate() {
        let Some(kind) = kind(weave.project, place) else {
            wrong.push(format!("{}: no rule says what this is", place.display()));
            continue;
        };
        *kinds.entry(kind).or_default() += 1;
        let name = format!("s{n}");
        let seat = weave.seat(&name);
        let left = weave.leave(thing, &seat.join(place));
        let out = verb.run(&weave, &seat, &name);
        let said = cli::describe(&out);
        let gone = left.symlink_metadata().is_err();
        let mut complain = |what: &str| {
            wrong.push(format!(
                "{verb:?} {thing:?} in \"{}\" ({kind:?}): {what}\n{said}",
                place.display()
            ));
        };
        if gone {
            match may_go(kind, thing) {
                None => complain("GONE"),
                Some(_) if !out.status.success() || seat.exists() => complain("cut short"),
                Some(_) => {}
            }
            continue;
        }
        if out.status.success() {
            complain("exit 0, and it stands");
            continue;
        }
        if may_go(kind, thing).is_some() {
            complain("refused, where it may go");
            continue;
        }
        let named = match kind {
            Kind::HoldsWhatRwvLinked | Kind::CopiedFromThePrimary => place.clone(),
            _ => {
                let below = left.strip_prefix(seat.join(place)).unwrap();
                place.join(below.components().next().unwrap())
            }
        };
        let leaf = named.file_name().unwrap().to_str().unwrap();
        let in_a_checkout = matches!(kind, Kind::InTheMember | Kind::InTheProject);
        let whole = named.to_str().unwrap().replace('\\', "/");
        if !said.contains(if in_a_checkout { leaf } else { &whole }) {
            complain("not named");
        }
        if in_a_checkout {
            continue;
        }
        let from = match verb {
            Verb::Delete => &weave.root,
            Verb::Retire => &seat,
        };
        let mut last = said.clone();
        for _ in 0..3 {
            let Some(line) = offered(&last).filter(|_| seat.exists()) else {
                break;
            };
            last = cli::describe(&common::run_advised(line, from));
        }
        if seat.exists() {
            complain(&format!("the lines printed do not lead out:\n{last}"));
        }
    }
    assert!(
        weave.root.join("shared/blob").exists(),
        "the linked entry's source"
    );
    assert_eq!(kinds.len(), 8, "the walk met every kind: {kinds:?}");
    assert!(wrong.is_empty(), "{}\n\n{}", wrong.len(), wrong.join("\n"));
}

macro_rules! swept {
    ($($name:ident: $thing:ident;)*) => {
        mod by_workweave_delete {
            use super::*;
            $(#[test] fn $name() { sweep(Verb::Delete, Thing::$thing); })*
        }
        mod by_land_retire {
            use super::*;
            $(#[test] fn $name() { sweep(Verb::Retire, Thing::$thing); })*
        }
        mod by_member_remove {
            use super::*;
            $(#[test] fn $name() { sweep_member_remove(Thing::$thing); })*
        }
    };
}

swept! {
    a_file: File;
    a_folder_with_a_file: FolderWithAFile;
    an_ignored_file: IgnoredFile;
    an_empty_folder: EmptyFolder;
    a_link_leading_out: LinkLeadingOut;
    a_clone_with_a_stash: CloneWithAStash;
    a_clone_in_an_ignored_folder: CloneInAnIgnoredFolder;
}

/// A member's removal takes that member's directory and nothing beside it.
fn sweep_member_remove(thing: Thing) {
    let weave = Weave::new("team/app");
    let first = weave.seat("walked");
    let mut wrong = Vec::new();
    for (n, place) in places(&first).iter().enumerate() {
        let seat = weave.seat(&format!("s{n}"));
        let left = weave.leave(thing, &seat.join(place));
        let out = cli::run(&["member", "remove", "--delete", EXTRA], &seat);
        let gone = left.symlink_metadata().is_err();
        let may = is_in(place, EXTRA) && may_go(Kind::InTheMember, thing).is_some();
        let refused = !out.status.success();
        if gone != may || refused != (is_in(place, EXTRA) && !may) {
            wrong.push(format!(
                "member remove, {thing:?} in \"{}\": gone {gone}, may go {may}\n{}",
                place.display(),
                cli::describe(&out)
            ));
        }
    }
    assert!(wrong.is_empty(), "{}\n\n{}", wrong.len(), wrong.join("\n"));
}

/// The places of what rwv makes, where something else stands instead.
#[test]
fn what_stands_in_the_place_of_what_rwv_made_is_not_taken_for_it() {
    let folder = |at: &Path| {
        std::fs::create_dir_all(at).unwrap();
        std::fs::write(at.join("brief.md"), "mine\n").unwrap();
    };
    type Put<'a> = &'a dyn Fn(&Path) -> PathBuf;
    let cases: [(&str, Put); 6] = [
        ("shared", &|seat| {
            let at = seat.join("shared");
            repoweave::symlink::remove(&at).unwrap();
            folder(&at);
            at
        }),
        (EXTRA, &|seat| {
            let at = common::under(seat, EXTRA);
            std::fs::remove_dir_all(&at).unwrap();
            folder(&at);
            at
        }),
        ("local/owner/extra", &|seat| {
            succeed(seat, &["member", "remove", "--delete", EXTRA]);
            let at = common::under(seat, EXTRA);
            folder(&at);
            at
        }),
        (".rwv-notes", &|seat| {
            let at = seat.join(".rwv-notes");
            folder(&at);
            at
        }),
        ("local/owner/.extra.rwv-replaced", &|seat| {
            let at = common::under(seat, "local/owner/.extra.rwv-replaced");
            folder(&at);
            at
        }),
        ("project", &|seat| {
            let at = seat.join("projects/app");
            std::fs::remove_dir_all(&at).unwrap();
            folder(&at);
            at
        }),
    ];
    let weave = Weave::new("app");
    let mut wrong = Vec::new();
    for verb in [Verb::Delete, Verb::Retire] {
        for (n, (named, put)) in cases.iter().enumerate() {
            let name = format!("{}{n}", format!("{verb:?}").to_lowercase());
            let seat = weave.seat(&name);
            let at = put(&seat);
            let out = verb.run(&weave, &seat, &name);
            let said = cli::describe(&out);
            let stands = at.join("brief.md").exists();
            if !stands || out.status.success() || !said.contains(named) {
                wrong.push(format!(
                    "{verb:?}, case {n}, {named}: stands {stands}\n{said}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}\n\n{}", wrong.len(), wrong.join("\n"));
}

/// `git worktree remove` takes such an edit without a word, as nothing git
/// says of the checkout names it.
#[test]
fn an_edit_git_was_told_not_to_look_for_goes_as_with_git() {
    let weave = Weave::new("app");
    let marked = |told: &str, name: &str| {
        let seat = weave.seat(name);
        let lib = common::under(&seat, LIB);
        common::git_in(&lib, &["update-index", told, "src/lib.rs"]);
        std::fs::write(lib.join("src/lib.rs"), "// mine\n").unwrap();
        seat
    };
    for told in ["--skip-worktree", "--assume-unchanged"] {
        let mark = told.trim_start_matches('-');
        for verb in [Verb::Delete, Verb::Retire] {
            let name = format!("{verb:?}-{mark}");
            let seat = marked(told, &name);
            let out = verb.run(&weave, &seat, &name);
            assert!(out.status.success(), "{}", cli::describe(&out));
            assert!(!seat.exists(), "{}", cli::describe(&out));
        }
        let seat = marked(told, &format!("Remove-{mark}"));
        succeed(&seat, &["member", "remove", "--delete", LIB]);
        assert!(!common::under(&seat, LIB).exists());
    }
}
