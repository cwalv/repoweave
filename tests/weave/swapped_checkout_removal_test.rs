//! A member's checkout a person moved away, with a link in its place: a
//! removal takes nothing out through the link, and names the path it left.

#![cfg(unix)]

use crate::common;
use crate::common::cli::{self, describe, run, succeed};
use repoweave::refusal::RefusalKind;
use std::path::{Path, PathBuf};

const LIB: &str = "github/acme/lib";
const REMOVE: &[&str] = &["member", "remove", LIB, "--delete"];

struct Weave {
    of: common::PushWorkspace,
    seat: PathBuf,
}

impl Weave {
    fn new() -> Self {
        Self::over(common::build_workspace("proj", &[(LIB, "owned")]))
    }

    fn over(of: common::PushWorkspace) -> Self {
        for name in ["seat", "other"] {
            succeed(
                &["workweave", "create", "--project", "proj", name],
                &of.workspace,
            );
        }
        let seat = of
            .workspace
            .with_file_name(".workweaves")
            .join("proj--seat");
        Self { of, seat }
    }

    fn others(&self) -> PathBuf {
        self.seat.with_file_name("proj--other").join(LIB)
    }

    /// Put a link to `to` in the place of the seat's checkout.
    fn swap_for_a_link(&self, to: &Path) {
        let at = self.seat.join(LIB);
        std::fs::rename(&at, self.of.workspace.with_file_name("moved")).unwrap();
        std::os::unix::fs::symlink(to, at).unwrap();
    }
}

/// Give the checkout at `dir` a file git ignores, and answer all it holds.
fn with_an_ignored_file(dir: &Path) -> Vec<String> {
    let exclude = common::git_in(dir, &["rev-parse", "--git-path", "info/exclude"]);
    std::fs::write(dir.join(exclude), "ignored\n").unwrap();
    std::fs::write(dir.join("ignored"), "nowhere else\n").unwrap();
    held(dir)
}

/// What stands in the checkout at `dir`, which its store still counts.
fn held(dir: &Path) -> Vec<String> {
    common::git_in(dir, &["status"]);
    held_files(dir)
}

fn held_files(dir: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(dir).unwrap();
    let mut names: Vec<String> = entries
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Require that `said` names the checkout, the link at `link` and `to` where it
/// leads, that the project still lists the member, and that the command printed
/// takes it out and leaves the link.
fn names_the_link_and_leads_out(said: &str, weave: &Weave, link: &Path, to: &Path) {
    let checkout = weave.seat.join(LIB);
    let stands = format!(
        "a link stands at {}, leading to {}",
        link.display(),
        to.display()
    );
    for named in [checkout.display().to_string(), stands] {
        assert!(said.contains(&named), "{named}: {said}");
    }
    let lists = || {
        let manifest = weave.seat.join("projects/proj/rwv.toml");
        std::fs::read_to_string(manifest).unwrap().contains(LIB)
    };
    assert!(lists(), "{said}");
    let command = common::advised_command(said, "rwv ");
    let out = common::run_advised(&command, &weave.seat);
    assert!(out.status.success(), "{command}: {}", describe(&out));
    assert!(!lists(), "{said}");
    assert!(link.is_symlink(), "{said}");
}

fn nothing_behind_the_link_goes(to: impl Fn(&Weave) -> PathBuf) {
    let weave = Weave::new();
    let to = to(&weave);
    let before = with_an_ignored_file(&to);
    weave.swap_for_a_link(&to);

    let out = run(REMOVE, &weave.seat);

    let said = describe(&out);
    assert_eq!(held(&to), before, "{said}");
    assert!(!out.status.success(), "{said}");
    names_the_link_and_leads_out(&said, &weave, &weave.seat.join(LIB), &to);
    assert_eq!(held(&to), before, "{said}");
}

#[test]
fn a_member_remove_leaves_the_primarys_clone_a_link_leads_to() {
    nothing_behind_the_link_goes(|weave| weave.of.workspace.join(LIB));
}

#[test]
fn a_member_remove_leaves_another_workweaves_checkout_a_link_leads_to() {
    nothing_behind_the_link_goes(Weave::others);
}

#[test]
fn a_member_remove_leaves_a_repository_outside_the_weave_a_link_leads_to() {
    nothing_behind_the_link_goes(|weave| {
        let outside = weave.of.workspace.with_file_name("outside");
        let clone = weave.of.workspace.join(LIB);
        let words = [clone.as_os_str(), outside.as_os_str()];
        let made = common::git().args(["clone", "-q"]).args(words).output();
        assert!(made.unwrap().status.success());
        outside
    });
}

/// What the checkout holds is told by its files alone once its record goes.
#[test]
fn a_member_remove_leaves_the_seats_own_checkout_a_link_leads_to() {
    let weave = Weave::new();
    let before = with_an_ignored_file(&weave.seat.join(LIB));
    let moved = weave.of.workspace.with_file_name("moved");
    weave.swap_for_a_link(&moved);

    let said = describe(&run(REMOVE, &weave.seat));

    assert_eq!(held(&moved), before, "{said}");
    names_the_link_and_leads_out(&said, &weave, &weave.seat.join(LIB), &moved);
}

#[test]
fn a_member_remove_leaves_what_a_linked_directory_of_checkouts_leads_to() {
    let weave = Weave::new();
    let before = with_an_ignored_file(&weave.others());
    let to = weave.others().parent().unwrap().to_owned();
    let checkouts = link_above(&weave, &to);

    let said = describe(&run(REMOVE, &weave.seat));

    assert_eq!(held(&weave.others()), before, "{said}");
    names_the_link_and_leads_out(&said, &weave, &checkouts, &to);
    assert_eq!(held(&weave.others()), before, "{said}");
}

/// Put a link to `to` in the place of the directory the seat's checkout is in.
fn link_above(weave: &Weave, to: &Path) -> PathBuf {
    let checkouts = weave.seat.join("github/acme");
    std::fs::rename(&checkouts, weave.of.workspace.with_file_name("moved")).unwrap();
    std::os::unix::fs::symlink(to, &checkouts).unwrap();
    checkouts
}

/// The two closures, run in the store, leave no record that spells the
/// checkout's path.
fn a_link_above_is_seen(before_the_seats: impl Fn(&Path), after_the_swap: impl Fn(&Path)) {
    let of = common::build_workspace("proj", &[(LIB, "owned")]);
    let store = of.workspace.join(LIB);
    before_the_seats(&store);
    let weave = Weave::over(of);
    let before = with_an_ignored_file(&weave.others());
    let to = weave.others().parent().unwrap().to_owned();
    let link = link_above(&weave, &to);
    after_the_swap(&store);

    let said = describe(&run(REMOVE, &weave.seat));

    assert_eq!(held(&weave.others()), before, "{said}");
    let stands = format!("{}, leading to {}", link.display(), to.display());
    assert!(said.contains(&stands), "{stands}: {said}");
}

#[test]
fn a_link_above_a_checkout_whose_record_is_gone_is_not_followed() {
    let forget = |store: &Path| {
        let private = store.join(".git/worktrees");
        for record in std::fs::read_dir(private).unwrap() {
            let record = record.unwrap().path();
            let of = std::fs::read_to_string(record.join("gitdir")).unwrap();
            if of.contains("proj--seat") {
                std::fs::remove_dir_all(record).unwrap();
            }
        }
    };
    a_link_above_is_seen(|_| (), forget);
}

#[test]
fn a_link_above_a_checkout_recorded_by_a_relative_path_is_not_followed() {
    let relative = |store: &Path| {
        common::git_in(store, &["config", "worktree.useRelativePaths", "true"]);
    };
    a_link_above_is_seen(relative, |_| ());
}

/// A weave a person keeps elsewhere and reaches through a link.
#[test]
fn a_weave_reached_through_a_link_loses_its_checkouts_as_ever() {
    for how in [
        &["member", "remove", LIB, "--delete"][..],
        &["land", "--retire"],
        &["workweave", "delete", "--project", "proj", "seat"],
    ] {
        let of = common::build_workspace("proj", &[(LIB, "owned")]);
        let above = of.workspace.parent().unwrap();
        let name = above.file_name().unwrap().to_string_lossy();
        let through = above.with_file_name(format!("{name}-through"));
        std::os::unix::fs::symlink(above, &through).unwrap();
        let primary = through.join(of.workspace.file_name().unwrap());
        let seat = through.join("seats/seat");
        let place = [primary.display().to_string(), seat.display().to_string()];
        let create = ["workweave", "create", "--project", "proj", "seat"];
        let create = [&["-C", &place[0]], &create[..], &["--dir", &place[1]]].concat();
        let made = run(&create, above);
        let at = if how[0] == "workweave" {
            &place[0]
        } else {
            &place[1]
        };
        let removed = run(&[&["-C", at], how].concat(), above);
        std::fs::remove_file(&through).unwrap();

        assert!(made.status.success(), "{how:?}: {}", describe(&made));
        assert!(removed.status.success(), "{how:?}: {}", describe(&removed));
        assert!(!above.join("seats/seat").join(LIB).exists(), "{how:?}");
    }
}

const DELETE: &[&str] = &["workweave", "delete", "--project", "proj", "seat"];

/// Require that a removal refused for the link at `link` names it and where it
/// leads, and run the commands it prints.
fn follow_the_way_on(said: &str, link: &Path, to: &Path) {
    let stands = format!("{}, leading to {}", link.display(), to.display());
    assert!(said.contains(&stands), "{said}");
    for line in said.lines().map(str::trim) {
        let Some(rest) = line.strip_prefix("Take the link at ") else {
            continue;
        };
        let (at, rest) = rest.split_once(" away").unwrap();
        std::fs::remove_file(at).unwrap();
        let moved = rest.strip_prefix(", put the workweave at ");
        if let Some((from, _)) = moved.and_then(|rest| rest.split_once(" back there")) {
            std::fs::rename(from, at).unwrap();
        }
    }
    assert!(!link.is_symlink(), "{said}");
}

#[test]
fn a_workweave_a_link_to_another_stands_for_is_not_followed() {
    let weave = Weave::new();
    let to = weave.seat.with_file_name("proj--other");
    let moved = weave.seat.with_file_name("moved");
    std::fs::rename(&weave.seat, &moved).unwrap();
    std::fs::write(to.join(LIB).join("README"), "an edit\n").unwrap();
    let before = with_an_ignored_file(&to.join(LIB));
    std::os::unix::fs::symlink(&to, &weave.seat).unwrap();
    let discard = [DELETE, &["--discard-uncommitted", "--discard-unrecognized"]].concat();
    let of_a_member = [&["-w", "proj--seat"], REMOVE].concat();

    let mut said = String::new();
    for how in [DELETE, &discard, &of_a_member] {
        let out = run(how, &weave.of.workspace);

        said = describe(&out);
        assert!(to.join(LIB).exists(), "{how:?}: {said}");
        assert_eq!(held(&to.join(LIB)), before, "{how:?}: {said}");
        let edited = std::fs::read_to_string(to.join(LIB).join("README")).unwrap();
        assert_eq!(edited, "an edit\n", "{how:?}: {said}");
        assert!(!out.status.success(), "{how:?}: {said}");
        assert!(said.contains("`proj--other`"), "{how:?}: {said}");
        assert!(!said.contains("--discard"), "{how:?}: {said}");
    }
    follow_the_way_on(&said, &weave.seat, &to);
    std::fs::rename(&moved, &weave.seat).unwrap();
    succeed(DELETE, &weave.of.workspace);
    assert_eq!(held(&to.join(LIB)), before);
}

#[test]
fn a_workweave_moved_with_a_link_left_behind_is_removed_once_it_is_back() {
    for how in [DELETE, &["land", "--retire"], REMOVE] {
        let weave = Weave::new();
        let to = weave.seat.with_file_name("moved");
        std::fs::rename(&weave.seat, &to).unwrap();
        let before = with_an_ignored_file(&to.join(LIB));
        std::os::unix::fs::symlink(&to, &weave.seat).unwrap();
        let from = match how == DELETE {
            true => &weave.of.workspace,
            false => &weave.seat,
        };
        succeed(&["status"], &weave.seat);
        succeed(&["-w", "proj--seat", "status"], &weave.of.workspace);

        let out = run(how, from);

        let said = describe(&out);
        assert!(to.join(LIB).exists(), "{how:?}: {said}");
        assert_eq!(held(&to.join(LIB)), before, "{how:?}: {said}");
        assert!(!out.status.success(), "{how:?}: {said}");
        follow_the_way_on(&said, &weave.seat, &to);
        succeed(how, from);
        assert!(!weave.seat.join(LIB).exists(), "{how:?}: {said}");
    }
}

const DELETES_HERE: [&[&str]; 2] = [&["land", "--retire"], REMOVE];

/// Put a link to `to` in the place of the seat, which moves aside.
fn swap_the_seat(weave: &Weave, to: &Path) -> PathBuf {
    let moved = weave.seat.with_file_name("moved");
    std::fs::rename(&weave.seat, &moved).unwrap();
    std::os::unix::fs::symlink(to, &weave.seat).unwrap();
    moved
}

/// Require that `how` typed at `typed` refuses, names the seat's place and
/// `to`, and leaves what `to` holds.
fn refuses_where_the_seat_leads(how: &[&str], typed: &Path, weave: &Weave, to: &Path) -> String {
    let before = (held_files(to), held(&to.join(LIB)));
    let manifest = || std::fs::read(to.join("projects/proj/rwv.toml")).unwrap();
    let listed = manifest();
    let typed = typed.to_string_lossy();

    let out = run(&[&["-C", &typed], how].concat(), &weave.of.workspace);

    let said = cli::refused(&out, RefusalKind::StaleRegistryEntry);
    let stands = format!("{}, leading to {}", weave.seat.display(), to.display());
    assert!(said.contains(&stands), "{how:?}: {said}");
    let there = format!("rwv -C {} {}", to.display(), how.join(" "));
    assert!(said.contains(&there), "{how:?}: {said}");
    assert_eq!((held_files(to), held(&to.join(LIB))), before, "{said}");
    assert_eq!(manifest(), listed, "{said}");
    said
}

/// `command` as a person's shell runs it, standing in `dir`.
fn run_in_a_shell(command: &str, dir: &Path) -> std::process::Output {
    let mut shell = common::cleared_env::command("sh");
    let path = common::path_finding_this_rwv();
    shell.args(["-c", command]).current_dir(dir);
    let shell = shell.envs(common::git_config_env(&[])).env("PATH", path);
    shell.output().unwrap()
}

#[test]
fn a_deletion_typed_in_a_workweaves_place_that_leads_to_another_is_refused() {
    for how in DELETES_HERE {
        let weave = Weave::new();
        let to = weave.seat.with_file_name("proj--other");
        let moved = swap_the_seat(&weave, &to);

        for below in ["", LIB, "projects/.."] {
            refuses_where_the_seat_leads(how, &weave.seat.join(below), &weave, &to);
        }
        let entered = format!("cd {} && rwv {}", weave.seat.display(), how.join(" "));
        let out = run_in_a_shell(&entered, &weave.of.workspace);
        cli::refused(&out, RefusalKind::StaleRegistryEntry);
        succeed(&["-C", &weave.seat.to_string_lossy(), "status"], &to);

        let around = weave.seat.join("../proj--other");
        succeed(
            &[&["-C", &around.to_string_lossy()], how].concat(),
            &weave.of.workspace,
        );
        assert!(!to.join(LIB).exists(), "{how:?}");
        std::fs::remove_file(&weave.seat).unwrap();
        std::fs::rename(&moved, &weave.seat).unwrap();
        succeed(how, &weave.seat);
        assert!(!weave.seat.join(LIB).exists(), "{how:?}");
    }
}

#[test]
fn a_retire_continued_in_a_workweaves_place_that_leads_to_another_is_refused() {
    let weave = Weave::new();
    let to = weave.seat.with_file_name("proj--other");
    swap_the_seat(&weave, &to);
    let notes = to.join("notes.txt");
    std::fs::write(&notes, "mine\n").unwrap();
    let stopped = run(&["land", "--retire"], &to);
    assert!(!stopped.status.success(), "{}", describe(&stopped));
    std::fs::remove_file(&notes).unwrap();

    let go_on = &["land", "--continue"];
    let said = refuses_where_the_seat_leads(go_on, &weave.seat, &weave, &to);
    let discarding = [go_on, &["--discard-unlanded", "--discard-unrecognized"][..]].concat();
    refuses_where_the_seat_leads(&discarding, &weave.seat, &weave, &to);

    let mut lines = said.lines().map(str::trim);
    let printed = lines.find(|line| line.starts_with("rwv -C ")).unwrap();
    let out = run_in_a_shell(printed, &weave.of.workspace);
    assert!(out.status.success(), "{printed}: {}", describe(&out));
    assert!(!to.exists());
}

#[test]
fn a_deletion_typed_in_a_workweaves_place_that_leads_to_another_weaves_is_refused() {
    for of_one_name in [true, false] {
        for how in DELETES_HERE {
            let (weave, second) = (Weave::new(), Weave::new());
            let to = match of_one_name {
                true => second.seat.clone(),
                false => second.seat.with_file_name("proj--other"),
            };
            swap_the_seat(&weave, &to);

            refuses_where_the_seat_leads(how, &weave.seat, &weave, &to);

            succeed(how, &to);
            assert!(!to.join(LIB).exists(), "{how:?}");
        }
    }
}

/// The seat, moved aside, is whole again once it is back, though the workweave
/// a link in its place led to is gone.
#[test]
fn a_workweave_moved_aside_keeps_its_checkouts_when_the_one_in_its_place_goes() {
    let weave = Weave::new();
    let other = weave.seat.with_file_name("proj--other");
    let moved = swap_the_seat(&weave, &other);

    succeed(
        &["workweave", "delete", "--project", "proj", "other"],
        &weave.of.workspace,
    );
    std::fs::remove_file(&weave.seat).unwrap();
    std::fs::rename(&moved, &weave.seat).unwrap();

    common::git_in(weave.seat.join(LIB), &["status"]);
    common::git_in(weave.seat.join("projects/proj"), &["status"]);
    succeed(&["status"], &weave.seat);
}

/// A link of a person's own to a workweave is no workweave's place.
#[test]
fn a_deletion_typed_through_a_link_to_the_workweave_itself_goes_as_asked() {
    for name in ["current", "proj--seat"] {
        for how in DELETES_HERE {
            let weave = Weave::new();
            let links = weave.of.workspace.with_file_name("links");
            std::fs::create_dir(&links).unwrap();
            let link = links.join(name);
            std::os::unix::fs::symlink(&weave.seat, &link).unwrap();

            let typed = link.to_string_lossy();
            succeed(&[&["-C", &typed], how].concat(), &weave.of.workspace);

            assert!(!weave.seat.join(LIB).exists(), "{name} {how:?}");
        }
    }
}

/// Neither does doctor take the workweave for gone, nor the one the link leads
/// to for it: both keep their records, through a write of the index too.
#[test]
fn doctor_keeps_the_record_of_a_workweave_a_link_stands_for() {
    let weave = Weave::new();
    let primary = &weave.of.workspace;
    let away = primary.with_file_name("away");
    let marker = |at: &Path| std::fs::read(at.join(".rwv-workweave")).unwrap();
    let swaps = [
        ("seat", primary.clone()),
        ("seat", weave.seat.with_file_name("nowhere")),
        ("seat", weave.seat.with_file_name("proj--other")),
        ("other", weave.seat.clone()),
    ];
    for (round, (name, to)) in swaps.into_iter().enumerate() {
        let place = weave.seat.with_file_name(format!("proj--{name}"));
        std::fs::rename(&place, &away).unwrap();
        std::os::unix::fs::symlink(&to, &place).unwrap();
        let before = to.join(".rwv-workweave").exists().then(|| marker(&to));

        let said = describe(&run(&["doctor", "--fix"], primary));
        let another = format!("written-{round}");
        succeed(
            &["workweave", "create", "--project", "proj", &another],
            primary,
        );
        if before.is_some() {
            run(&["status"], &to);
        }
        let deleted = run(&["workweave", "delete", "--project", "proj", name], primary);

        assert!(!deleted.status.success(), "{}", describe(&deleted));
        assert!(!said.contains("pruned stale registry entry"), "{said}");
        let link = format!("a link stands at {}", place.display());
        assert!(said.contains(&link), "{to:?}: {said}");
        let after = to.join(".rwv-workweave").exists().then(|| marker(&to));
        assert_eq!(after, before, "{to:?}: {said}");
        std::fs::remove_file(&place).unwrap();
        std::fs::rename(&away, &place).unwrap();
    }
    let listed = describe(&run(&["workweave", "list"], primary));
    for name in ["proj--seat", "proj--other"] {
        let at = weave.seat.with_file_name(name).display().to_string();
        assert!(listed.contains(&at), "{listed}");
    }
}

/// An index holding the resolved path, as a write of it by an earlier release
/// left it: two workweaves at one directory, whose marker says whose it is.
/// `own` tells what became of the directory of the one a link stood for.
fn a_directory_recorded_for_two_is_the_ones_its_marker_names(own: &str) {
    for (gone, there) in [("seat", "other"), ("other", "seat"), ("far", "other")] {
        let weave = Weave::new();
        let primary = &weave.of.workspace;
        let mut place = weave.seat.with_file_name(format!("proj--{gone}"));
        if gone == "far" {
            place = primary.with_file_name("elsewhere");
            let create = ["workweave", "create", "--project", "proj", gone, "--dir"];
            succeed(&[&create[..], &[place.to_str().unwrap()]].concat(), primary);
        }
        let to = weave.seat.with_file_name(format!("proj--{there}"));
        if own != "back" {
            std::fs::write(place.join(LIB).join("mine"), "mine\n").unwrap();
            common::git_in(place.join(LIB), &["add", "mine"]);
            common::git_in(place.join(LIB), &["commit", "-qm", "mine"]);
            std::fs::rename(&place, primary.with_file_name("away")).unwrap();
        }
        if own == "linked" {
            std::os::unix::fs::symlink(&to, &place).unwrap();
        }
        let project = repoweave::manifest::ProjectName::new("proj").unwrap();
        let index = repoweave::workweave_index::index_path(primary, &project).unwrap();
        let index = PathBuf::from(index.to_string());
        let quoted = |path: &Path| format!("\"{}\"", path.display());
        let released = std::fs::read_to_string(&index).unwrap();
        let released = released.replace(&quoted(&place), &quoted(&to));
        std::fs::write(&index, released).unwrap();
        let marker = std::fs::read(to.join(".rwv-workweave")).unwrap();
        let before = with_an_ignored_file(&to.join(LIB));
        let delete = ["workweave", "delete", "--project", "proj", gone];
        let address = format!("proj--{gone}");

        succeed(&["status"], &to);
        let others = ["workweave", "delete", "--project", "proj", there];
        for how in [&delete[..], &others, &[&["-w", &address], REMOVE].concat()] {
            let out = run(how, primary);
            let said = describe(&out);
            assert!(to.join(LIB).exists(), "{gone} {how:?}: {said}");
            assert!(!out.status.success(), "{gone} {how:?}: {said}");
            assert!(said.contains(&format!("`proj--{there}`")), "{said}");
            assert!(said.contains("doctor --fix"), "{gone} {how:?}: {said}");
        }
        let retired = describe(&run(&["land", "--retire"], &to));
        assert!(retired.contains("doctor --fix"), "{gone}: {retired}");
        assert!(describe(&run(&["doctor"], primary)).contains("stale-registry-entry"));
        let found = describe(&run(&["doctor", "--json"], primary));
        assert!(found.contains(&format!("`{there}`")), "{gone}: {found}");
        let said = describe(&run(&["doctor", "--fix"], primary));
        let out = run(&delete, primary);

        let deleted = describe(&out);
        assert_eq!(out.status.success(), own == "back", "{said}\n{deleted}");
        let names = match own {
            "back" => format!("dropped the record of {address}"),
            "gone" => format!("left: {LIB} {address}: unlanded"),
            _ => format!("Take the link at {} away", place.display()),
        };
        assert!(deleted.contains(&names), "{said}\n{deleted}");
        if own == "linked" {
            std::fs::remove_file(&place).unwrap();
            let deleted = describe(&run(&delete, primary));
            let names = format!("left: {LIB} {address}: unlanded");
            assert!(deleted.contains(&names), "{deleted}");
        }
        assert!(!place.exists(), "{said}\n{deleted}");
        assert_eq!(std::fs::read(to.join(".rwv-workweave")).unwrap(), marker);
        assert_eq!(held(&to.join(LIB)), before, "{gone}: {said}");
        let listed = describe(&run(&["workweave", "list"], primary));
        assert!(listed.contains(&to.display().to_string()), "{listed}");
        succeed(&["land", "--retire"], &to);
    }
}

#[test]
fn a_directory_recorded_for_two_behind_a_link_is_the_ones_its_marker_names() {
    a_directory_recorded_for_two_is_the_ones_its_marker_names("linked");
}

#[test]
fn a_workweave_recorded_at_anothers_directory_is_recorded_at_its_own_again() {
    a_directory_recorded_for_two_is_the_ones_its_marker_names("back");
}

#[test]
fn a_gone_workweave_recorded_at_anothers_directory_is_deleted_as_any_other() {
    a_directory_recorded_for_two_is_the_ones_its_marker_names("gone");
}

#[test]
fn a_link_to_another_weaves_workweave_of_the_same_name_is_not_called_a_move() {
    let (weave, others) = (Weave::new(), Weave::new());
    std::fs::rename(&weave.seat, weave.seat.with_file_name("moved")).unwrap();
    std::os::unix::fs::symlink(&others.seat, &weave.seat).unwrap();
    let before = with_an_ignored_file(&others.seat.join(LIB));

    let out = run(DELETE, &weave.of.workspace);

    let said = describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(!said.contains("mv "), "{said}");
    let whose = others.of.workspace.display().to_string();
    assert!(said.contains(&whose), "{said}");
    follow_the_way_on(&said, &weave.seat, &others.seat);
    assert_eq!(held(&others.seat.join(LIB)), before, "{said}");
}

/// A container that is itself a link by a person's own setting.
#[test]
fn a_linked_container_loses_its_checkouts_as_ever() {
    for how in [
        &["member", "remove", LIB, "--delete"][..],
        &["land", "--retire"],
        &["workweave", "delete", "--project", "proj", "seat"],
    ] {
        let of = common::build_workspace("proj", &[(LIB, "owned")]);
        let elsewhere = of.workspace.with_file_name("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let container = of.workspace.with_file_name(".workweaves");
        let _ = std::fs::remove_dir(&container);
        std::os::unix::fs::symlink(&elsewhere, &container).unwrap();
        let create = ["workweave", "create", "--project", "proj", "seat"];
        succeed(&create, &of.workspace);
        let seat = container.join("proj--seat");

        let from = if how[0] == "workweave" {
            &of.workspace
        } else {
            &seat
        };
        succeed(how, from);

        assert!(!seat.join(LIB).exists(), "{how:?}");
        assert!(container.is_symlink(), "{how:?}");
    }
}

/// Where the disk takes two spellings for one directory, each reaches it.
#[test]
fn a_workweave_whose_path_the_disk_spells_another_way_is_deleted() {
    let of = common::build_workspace("proj", &[(LIB, "owned")]);
    let above = of.workspace.parent().unwrap();
    std::fs::create_dir(above.join("Seats")).unwrap();
    let mut spelled = vec![above.join("cafe\u{301}/seat")];
    if above.join("seats").exists() {
        spelled.push(above.join("seats/seat"));
    }
    for seat in spelled {
        let create = ["workweave", "create", "--project", "proj", "seat", "--dir"];
        let create = [&create[..], &[seat.to_str().unwrap()]].concat();
        succeed(&create, &of.workspace);
        let delete = ["workweave", "delete", "--project", "proj", "seat"];

        succeed(&delete, &of.workspace);

        assert!(!seat.exists());
    }
}

#[test]
fn a_locked_checkout_is_left_whole() {
    for how in [
        REMOVE,
        &["workweave", "delete", "--project", "proj", "seat"],
    ] {
        let weave = Weave::new();
        let at = weave.seat.join(LIB);
        let before = with_an_ignored_file(&at);
        common::git_in(&at, &["worktree", "lock", "."]);
        let from = if how == REMOVE {
            &weave.seat
        } else {
            &weave.of.workspace
        };

        let out = run(how, from);

        let said = describe(&out);
        assert!(!out.status.success(), "{said}");
        assert_eq!(held(&at), before, "{how:?}: {said}");
        assert!(said.contains("lock"), "{how:?}: {said}");
    }
}

#[cfg(feature = "test-pause")]
#[test]
fn a_checkout_locked_since_its_removal_was_killed_is_left_whole() {
    let weave = Weave::new();
    let at = weave.seat.join(LIB);
    let before = with_an_ignored_file(&at);
    killed_after_its_mark(&weave);
    common::git_in(&at, &["worktree", "lock", "."]);

    let said = describe(&run(&["doctor", "--fix"], &weave.of.workspace));
    let said = said + &describe(&run(&["doctor", "--fix"], &weave.seat));

    assert_eq!(held(&at), before, "{said}");
}

/// The folder the link leads to holds no checkout, only a person's files.
#[cfg(feature = "test-pause")]
#[test]
fn a_killed_removal_is_not_finished_through_a_link_above() {
    let weave = Weave::new();
    killed_after_its_mark(&weave);
    let elsewhere = weave.of.workspace.with_file_name("elsewhere");
    let mine = elsewhere.join("lib/mine.txt");
    std::fs::create_dir_all(mine.parent().unwrap()).unwrap();
    std::fs::write(&mine, "nowhere else\n").unwrap();
    link_above(&weave, &elsewhere);

    let said = describe(&run(&["doctor", "--fix"], &weave.of.workspace));
    let said = said + &describe(&run(&["doctor", "--fix"], &weave.seat));

    assert!(mine.exists(), "{said}");
}

#[cfg(feature = "test-pause")]
fn killed_after_its_mark(weave: &Weave) {
    let mut removal = common::rwv_std();
    removal.args(REMOVE).current_dir(&weave.seat);
    let pause = weave.of.workspace.with_file_name("pause");
    let held_there = common::pause::Paused::spawn(removal, "remove-marked", &pause);
    held_there.unwrap_or_else(|e| panic!("{e}")).kill();
}

/// A removal killed after its mark, then the swap, then each verb that would
/// take the removal up again. The jj engine records none killed there, so its
/// doctor has nothing to name.
#[cfg(feature = "test-pause")]
#[test]
fn a_killed_removal_is_not_finished_through_a_link() {
    for next in [REMOVE, &["doctor", "--fix"]] {
        let weave = Weave::new();
        killed_after_its_mark(&weave);
        let before = with_an_ignored_file(&weave.others());
        weave.swap_for_a_link(&weave.others());

        let said = describe(&run(next, &weave.seat));
        let said = said + &describe(&run(&["doctor", "--fix"], &weave.of.workspace));

        assert_eq!(held(&weave.others()), before, "{next:?}: {said}");
        assert!(weave.seat.join(LIB).is_symlink(), "{next:?}: {said}");
        let at = weave.seat.join(LIB).display().to_string();
        let by_git = !weave.of.workspace.join(LIB).join(".jj").exists();
        let recorded = next == REMOVE || by_git;
        assert!(!recorded || said.contains(&at), "{next:?}: {said}");
    }
}
