//! What a verb that keeps edits does over a repository of a person's inside
//! the checkout, with a commit or with none: it stays.

use crate::common;
use common::scenario_sandbox::{Machine, Repo, Sandbox, Seed};
use std::path::{Path, PathBuf};

const APP: &str = "local/remotes/app";
const LIB: &str = "local/remotes/lib";

struct Weave {
    sb: Sandbox,
    root: PathBuf,
    seat: PathBuf,
}

struct Told {
    exit: i32,
    said: String,
}

impl Weave {
    fn new() -> Self {
        let sb = Sandbox::new(Seed::default().history("linear"));
        let root = sb.prepare_machine(Machine::A);
        let seat = sb.workweave_container(Machine::A).join("proj--feat");
        let weave = Self { sb, root, seat };
        let clone = weave.sb.clone_command(Repo::Proj);
        let clone: Vec<&str> = clone.iter().map(String::as_str).collect();
        weave.ends(&weave.root, &clone);
        weave.ends(&weave.root, &["workweave", "create", "feat"]);
        weave
    }

    /// A sync that stopped on a conflict in `lib`, once `app` had come forward
    /// over a commit that takes `gone` away and changes `both`.
    fn stopped_sync() -> Self {
        let weave = Self::new();
        let (app, lib) = (weave.at(APP), weave.at(LIB));
        write(&app, "gone", "once here\n");
        write(&app, "both", "first\n");
        weave.commit(&app, "the seat's files");
        write(&lib, "lib.txt", "mine\n");
        weave.commit(&lib, "the seat's lib");
        write(&lib, "later", "later\n");
        weave.commit(&lib, "what the rebase had not come to");
        weave.ends(&weave.seat, &["lock", "--commit"]);

        let app = common::under(&weave.root, APP);
        let lib = common::under(&weave.root, LIB);
        let feat = ["merge", "-q", "--ff-only", "proj--feat"];
        weave.sb.git_ok(&app, &feat);
        weave.sb.git_ok(&app, &["rm", "-q", "gone"]);
        write(&app, "both", "second\n");
        weave.commit(&app, "takes one away");
        write(&lib, "lib.txt", "theirs\n");
        weave.commit(&lib, "another lib");
        weave.ends(&weave.root, &["lock", "--commit"]);
        let stopped = weave.told(&weave.seat, &["sync"]);
        assert!(stopped.said.contains("conflict"), "{}", stopped.said);
        weave
    }

    fn at(&self, repo: &str) -> PathBuf {
        common::under(&self.seat, repo)
    }

    fn commit(&self, at: &Path, message: &str) {
        self.sb.git_ok(at, &["add", "-A"]);
        self.sb.git_ok(at, &["commit", "-qm", message]);
    }

    fn told(&self, at: &Path, args: &[&str]) -> Told {
        let out = self.sb.rwv_command(at, args).output().unwrap();
        let said = [&out.stdout, &out.stderr].map(|text| String::from_utf8_lossy(text).to_string());
        Told {
            exit: out.status.code().unwrap(),
            said: said.concat(),
        }
    }

    #[track_caller]
    fn ends(&self, at: &Path, args: &[&str]) -> String {
        let told = self.told(at, args);
        assert_eq!(told.exit, 0, "rwv {args:?}:\n{}", told.said);
        told.said
    }

    fn init(&self, at: &Path, has_commit: bool) {
        write(at, "z", "mine\n");
        self.sb.git_ok(at, &["init", "-q"]);
        if has_commit {
            self.commit(at, "mine");
        }
    }

    /// Each path the restore point `name` of `repo` holds.
    fn held(&self, repo: &str, name: &str) -> Vec<String> {
        let point = format!("refs/rwv/backup/{name}");
        let listed = self
            .sb
            .git_ok(&self.at(repo), &["ls-tree", "-r", "--name-only", &point]);
        listed.lines().map(str::to_owned).collect()
    }

    fn points(&self, clone: &Path) -> String {
        let args = ["for-each-ref", "--format=%(refname)", "refs/rwv/backup/"];
        self.sb.git_ok(clone, &args)
    }
}

fn write(at: &Path, file: &str, text: &str) {
    let path = common::under(at, file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn read(at: &Path, file: &str) -> String {
    std::fs::read_to_string(common::under(at, file)).unwrap_or_else(|_| "(gone)".into())
}

const KEPT: &str = "proj--feat/aborted-working-copy";

#[test]
fn abort_ends_over_a_repository_inside_and_leaves_it() {
    for has_commit in [false, true] {
        let weave = Weave::stopped_sync();
        let (app, lib) = (weave.at(APP), weave.at(LIB));
        for nest in [app.join("nest"), app.join("new/nest"), lib.join("nest")] {
            weave.init(&nest, has_commit);
        }
        write(&app, "both", "edited\n");
        write(&app, "new/beside", "beside\n");

        weave.ends(&weave.seat, &["abort"]);

        for nest in [app.join("nest"), app.join("new/nest"), lib.join("nest")] {
            assert_eq!(read(&nest, "z"), "mine\n");
        }
        assert_eq!(read(&app, "both"), "first\n");
        assert_eq!(read(&lib, "lib.txt"), "mine\n");
        assert_eq!(weave.held(APP, KEPT), ["README", "both", "new/beside"]);
        weave.ends(
            &weave.seat,
            &["restore-point", "restore", APP, KEPT, "--", "both"],
        );
        assert_eq!(read(&app, "both"), "edited\n");
        assert_eq!(read(&app.join("nest"), "z"), "mine\n");
    }
}

#[test]
fn a_checkout_with_a_repository_inside_that_holds_nothing_is_deleted_with_its_edits_kept() {
    let weave = Weave::new();
    let app = weave.at(APP);
    write(&app, "README", "edited\n");
    std::fs::create_dir(app.join("nest")).unwrap();
    weave.sb.git_ok(&app.join("nest"), &["init", "-q"]);

    let delete = ["workweave", "delete", "feat", "--discard-uncommitted"];
    weave.ends(&weave.root, &delete);

    assert!(!app.exists());
    let app = common::under(&weave.root, APP);
    let point = weave.points(&app);
    assert_eq!(
        weave.sb.git_ok(&app, &["show", &format!("{point}:README")]),
        "edited"
    );
}

#[test]
fn abort_takes_nothing_from_a_repository_in_the_place_of_a_file_it_writes() {
    type InPlace = fn(&Weave) -> PathBuf;
    let places: [(&str, InPlace); 6] = [
        ("a file abort brings back", |weave| {
            weave.at(APP).join("gone")
        }),
        ("a tracked file", |weave| {
            std::fs::remove_file(weave.at(APP).join("both")).unwrap();
            weave.at(APP).join("both")
        }),
        ("a file taken out of the index", |weave| {
            weave
                .sb
                .git_ok(&weave.at(APP), &["rm", "-q", "--cached", "both"]);
            std::fs::remove_file(weave.at(APP).join("both")).unwrap();
            weave.at(APP).join("both")
        }),
        ("a tracked file, in a folder", |weave| {
            std::fs::remove_file(weave.at(APP).join("both")).unwrap();
            weave.at(APP).join("both/nest")
        }),
        ("a tracked file of the stopped repo, in a folder", |weave| {
            std::fs::remove_file(weave.at(LIB).join("README")).unwrap();
            weave.at(LIB).join("README/nest")
        }),
        ("a file the stopped rebase had not come to", |weave| {
            weave.at(LIB).join("later")
        }),
    ];
    for (place, make) in places {
        let weave = Weave::stopped_sync();
        let nest = make(&weave);
        weave.init(&nest, false);
        let told = weave.told(&weave.seat, &["abort"]);
        assert_eq!(read(&nest, "z"), "mine\n", "{place}:\n{}", told.said);
        assert_eq!(told.exit, 1, "{place}:\n{}", told.said);
    }
}

#[test]
fn a_restore_onto_a_repository_inside_is_refused_and_deletes_nothing() {
    let places = [
        ("fresh", "fresh"),
        ("fresh/below", "fresh"),
        ("below/fresh", "below/fresh/nest"),
    ];
    for has_commit in [false, true] {
        for (file, nest) in places {
            let weave = Weave::new();
            let app = weave.at(APP);
            write(&app, file, "kept\n");
            let delete = ["workweave", "delete", "feat", "--discard-uncommitted"];
            weave.ends(&weave.root, &delete);
            weave.ends(&weave.root, &["workweave", "create", "feat"]);
            let point = weave.points(&app);
            let point = point.trim_start_matches("refs/rwv/backup/");
            let nest = app.join(nest);
            weave.init(&nest, has_commit);

            let whole = ["restore-point", "restore", APP, point];
            let one_path = [&whole[..], &["--", file]].concat();
            for restore in [&whole[..], &one_path] {
                let told = weave.told(&weave.seat, restore);
                assert_eq!(told.exit, 1, "{}", told.said);
                assert_eq!(read(&nest, "z"), "mine\n", "{}", told.said);
            }

            std::fs::remove_dir_all(&nest).unwrap();
            weave.ends(&weave.seat, &one_path);
            assert_eq!(read(&app, file), "kept\n");
        }
    }
}
