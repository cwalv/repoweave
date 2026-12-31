//! What `rwv workweave create` copies into a workweave: what a person, or a hook of
//! theirs, put in a copy's place meanwhile, and what a commit has there.
//!
//! The person acts from a `post-checkout` hook, which runs while the create does.

use crate::common;
#[cfg(unix)]
use crate::common::cli::describe;
use crate::common::cli::succeed;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;

const APP: &str = "github/acme/app";
const LIB: &str = "github/acme/lib";
const PROJECT: &str = "projects/proj";
const CREATE: &[&str] = &["workweave", "create", "--project", "proj", "seat"];

struct Weave {
    of: common::PushWorkspace,
    seat: PathBuf,
}

impl Weave {
    fn new(app_role: &str) -> Self {
        let of = common::build_workspace("proj", &[(APP, app_role), (LIB, "owned")]);
        let beside = of.workspace.parent().unwrap();
        let seat = common::under(beside, ".workweaves/proj--seat");
        Self { of, seat }
    }

    fn store(&self, repo: &str) -> PathBuf {
        common::under(&self.of.workspace, repo)
    }

    fn at(&self, file: &str) -> PathBuf {
        common::under(&self.seat, file)
    }

    /// Have `deeds` run in the checkout of `repo` as it is made, by a shell
    /// no variable of the create's git reaches.
    fn meanwhile(&self, repo: &str, deeds: &str) {
        let hooks = self.store(repo).join(".git/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        common::write_executable(
            &hooks.join("post-checkout"),
            format!("#!/bin/sh\nunset $(git rev-parse --local-env-vars)\n{deeds}\n"),
        );
    }
}

/// Have the project's `[workweave]` copy name `entries`, and commit `tracked`
/// (file, text) in the project; `deeds` run while its checkout is made.
fn copies(weave: &Weave, entries: &[&str], tracked: &[(&str, &str)], deeds: &str) {
    let project = weave.store(PROJECT);
    let mut manifest = std::fs::read_to_string(project.join("rwv.toml")).unwrap();
    manifest.push_str(&format!("\n[workweave]\ncopy = {entries:?}\n"));
    std::fs::write(project.join("rwv.toml"), manifest).unwrap();
    for (file, text) in tracked {
        let at = project.join(file);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, text).unwrap();
    }
    common::git_in(&project, &["add", "."]);
    common::git_in(&project, &["commit", "-qm", "what a create copies"]);
    weave.meanwhile(PROJECT, deeds);
}

fn write_in_primary(weave: &Weave, file: &str, text: &str) -> PathBuf {
    let at = weave.store(file);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(&at, text).unwrap();
    at
}

const PRIMARYS: &str = "the primary's own\n";

#[cfg(unix)]
#[test]
fn a_link_to_the_primarys_own_file_where_a_copy_goes_is_not_written_through() {
    let weave = Weave::new("owned");
    let primary = write_in_primary(&weave, ".env", PRIMARYS);
    let deeds = format!("ln -s '{}' ../../.env", primary.display());
    copies(&weave, &[".env"], &[], &deeds);

    let said = describe(&succeed(CREATE, &weave.of.workspace));

    let at = weave.at(".env");
    assert!(at.is_symlink(), "{said}");
    assert_eq!(
        std::fs::read_to_string(&primary).unwrap(),
        PRIMARYS,
        "{said}"
    );
    let link = format!("a link stands at {}", at.display());
    assert!(
        said.contains(&link) && said.contains("was not copied"),
        "{said}"
    );
}

#[cfg(unix)]
#[test]
fn a_dangling_link_where_a_copy_goes_is_not_written_through() {
    let weave = Weave::new("owned");
    let primary = write_in_primary(&weave, ".env", PRIMARYS);
    let gone = weave.seat.with_file_name("gone");
    let deeds = format!("ln -s '{}' ../../.env", gone.display());
    copies(&weave, &[".env"], &[], &deeds);

    let said = describe(&succeed(CREATE, &weave.of.workspace));

    let at = weave.at(".env");
    assert_eq!(std::fs::read_link(&at).unwrap(), gone, "{said}");
    assert!(!gone.exists(), "{said}");
    assert_eq!(
        std::fs::read_to_string(&primary).unwrap(),
        PRIMARYS,
        "{said}"
    );
    assert!(said.contains("was not copied"), "{said}");
}

#[cfg(unix)]
#[test]
fn a_link_above_where_a_copy_goes_is_not_written_through() {
    let weave = Weave::new("owned");
    let primary = write_in_primary(&weave, "conf/env", PRIMARYS);
    let dir = primary.parent().unwrap();
    let deeds = format!("ln -s '{}' ../../conf", dir.display());
    copies(&weave, &["conf/env"], &[], &deeds);

    let said = describe(&succeed(CREATE, &weave.of.workspace));

    assert!(weave.at("conf").is_symlink(), "{said}");
    assert_eq!(
        std::fs::read_to_string(&primary).unwrap(),
        PRIMARYS,
        "{said}"
    );
    assert!(said.contains("was not copied"), "{said}");
}

#[cfg(unix)]
#[test]
fn a_linked_directory_inside_a_copied_directory_is_not_written_through() {
    let weave = Weave::new("owned");
    let primary = write_in_primary(&weave, "conf/sub/f", PRIMARYS);
    write_in_primary(&weave, "conf/plain", "copied\n");
    let sub = primary.parent().unwrap();
    let deeds = format!("mkdir ../../conf; ln -s '{}' ../../conf/sub", sub.display());
    copies(&weave, &["conf"], &[], &deeds);

    let said = describe(&succeed(CREATE, &weave.of.workspace));

    assert!(weave.at("conf/sub").is_symlink(), "{said}");
    assert_eq!(
        std::fs::read_to_string(&primary).unwrap(),
        PRIMARYS,
        "{said}"
    );
    let plain = std::fs::read_to_string(weave.at("conf/plain"));
    assert_eq!(plain.unwrap(), "copied\n", "{said}");
    assert!(said.contains("was not copied"), "{said}");
}

#[cfg(unix)]
#[test]
fn a_tracked_link_the_primary_has_too_is_copied_in_silence() {
    let weave = Weave::new("owned");
    let entry = "projects/proj/conf";
    copies(&weave, &[entry], &[("conf/f", "tracked\n")], "");
    let project = weave.store(PROJECT);
    std::os::unix::fs::symlink("f", project.join("conf/l")).unwrap();
    common::git_in(&project, &["add", "."]);
    common::git_in(&project, &["commit", "-qm", "a tracked link"]);

    let said = describe(&succeed(CREATE, &weave.of.workspace));

    let at = weave.at(entry).join("l");
    assert_eq!(std::fs::read_link(at).unwrap(), Path::new("f"), "{said}");
    assert!(!said.contains("was not copied"), "{said}");
}

#[test]
fn a_file_a_hook_wrote_where_a_copy_goes_is_written_over() {
    let weave = Weave::new("owned");
    write_in_primary(&weave, ".env", PRIMARYS);
    copies(
        &weave,
        &[".env"],
        &[],
        "echo 'from the example' > ../../.env",
    );

    succeed(CREATE, &weave.of.workspace);

    let copied = std::fs::read_to_string(weave.at(".env"));
    assert_eq!(copied.unwrap(), PRIMARYS);
}

#[test]
fn a_tracked_file_edited_in_the_primary_is_not_copied_over_the_committed_one() {
    let weave = Weave::new("owned");
    let tracked = "projects/proj/conf/f";
    copies(
        &weave,
        &["projects/proj/conf"],
        &[("conf/f", "committed\n")],
        "",
    );
    let edited = weave.store(tracked);
    std::fs::write(edited, "edited in the primary\n").unwrap();

    succeed(CREATE, &weave.of.workspace);

    let copied = std::fs::read_to_string(weave.at(tracked));
    assert_eq!(copied.unwrap().trim_end(), "committed");
}

/// The seat itself moved away, with a link to the primary in its place.
#[cfg(unix)]
#[test]
fn a_create_writes_nothing_through_a_link_at_the_root() {
    let weave = Weave::new("owned");
    let primary = write_in_primary(&weave, ".env", PRIMARYS);
    let kept = weave.seat.with_file_name("kept");
    let (seat, to) = (weave.seat.display(), weave.of.workspace.display());
    let deeds = format!(
        "cd /; mv '{seat}' '{}'; ln -s '{to}' '{seat}'",
        kept.display()
    );
    copies(&weave, &[".env"], &[], &deeds);

    let out = common::cli::run(CREATE, &weave.of.workspace);

    let said = describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(weave.seat.is_symlink(), "{said}");
    let stands = std::fs::read_to_string(&primary).unwrap();
    assert_eq!(stands, PRIMARYS, "{said}");
    assert!(!weave.store(".rwv-workweave").exists(), "{said}");
}
