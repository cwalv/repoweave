//! What a verb that keeps edits does over a repository of a person's inside
//! the checkout, with a commit or with none: it stays.

use crate::common;
use common::scenario_sandbox::{Machine, Repo, Sandbox, Seed};
use std::path::{Path, PathBuf};

pub(super) const APP: &str = "local/remotes/app";
pub(super) const LIB: &str = "local/remotes/lib";

pub(super) struct Weave {
    pub(super) sb: Sandbox,
    pub(super) root: PathBuf,
    pub(super) seat: PathBuf,
}

pub(super) struct Told {
    pub(super) exit: i32,
    pub(super) said: String,
}

impl Told {
    /// Whether `words` were said, a folder in them with either slash.
    fn says(&self, words: &str) -> bool {
        let slashed = |text: &str| text.replace('\\', "/");
        slashed(&self.said).contains(&slashed(words))
    }
}

impl Weave {
    pub(super) fn new() -> Self {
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
    pub(super) fn stopped_sync() -> Self {
        let weave = Self::new();
        let (app, lib) = (weave.at(APP), weave.at(LIB));
        write(&app, "gone", "once here\n");
        write(&app, "folder/gone", "once here\n");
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
        weave.sb.git_ok(&app, &["rm", "-q", "gone", "folder/gone"]);
        write(&app, "both", "second\n");
        weave.commit(&app, "takes one away");
        write(&lib, "lib.txt", "theirs\n");
        write(&lib, "brought", "theirs\n");
        weave.commit(&lib, "another lib");
        weave.ends(&weave.root, &["lock", "--commit"]);
        let stopped = weave.told(&weave.seat, &["sync"]);
        assert!(stopped.said.contains("conflict"), "{}", stopped.said);
        weave
    }

    pub(super) fn at(&self, repo: &str) -> PathBuf {
        common::under(&self.seat, repo)
    }

    fn commit(&self, at: &Path, message: &str) {
        self.sb.git_ok(at, &["add", "-A"]);
        self.sb.git_ok(at, &["commit", "-qm", message]);
    }

    pub(super) fn told(&self, at: &Path, args: &[&str]) -> Told {
        let out = self.sb.rwv_command(at, args).output().unwrap();
        let said = [&out.stdout, &out.stderr].map(|text| String::from_utf8_lossy(text).to_string());
        Told {
            exit: out.status.code().unwrap(),
            said: said.concat(),
        }
    }

    #[track_caller]
    pub(super) fn ends(&self, at: &Path, args: &[&str]) -> String {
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

    /// The person's clone at `at`, staged with all their edits of `repo`.
    fn stage_clone(&self, repo: &Path, at: &Path) {
        self.init(at, true);
        self.sb.git_ok(repo, &["add", "-A"]);
    }

    /// Runs the git command `said` prints after `before`, which names `at`.
    fn runs_as_told(&self, said: &str, before: &str, at: &Path) {
        let (_, command) = said.split_once(before).unwrap();
        let words: Vec<&str> = command.lines().next().unwrap().split(' ').collect();
        assert_eq!(words[..2], ["git", "-C"]);
        assert_eq!(Path::new(words[2]), at);
        self.sb.git_ok(at, &words[3..]);
    }

    /// The submodule at `place` of `repo`, its files fetched.
    fn fill(&self, repo: &str, place: &str) -> PathBuf {
        let fill = ["-c", "protocol.file.allow=always", "submodule", "update"];
        let fill = [&fill[..], &["--init", "-q"]].concat();
        self.sb.git_ok(&self.at(repo), &fill);
        self.at(repo).join(place)
    }

    fn move_out(&self, nest: &Path) {
        std::fs::rename(nest, self.seat.with_file_name("elsewhere")).unwrap();
    }

    /// A new `feat`, and the name of the restore point that holds the edit
    /// `kept` in `file` of the one before it.
    pub(super) fn kept_in_a_point(&self, file: &str) -> String {
        write(&self.at(APP), file, "kept\n");
        let delete = ["workweave", "delete", "feat", "--discard-uncommitted"];
        self.ends(&self.root, &delete);
        self.ends(&self.root, &["workweave", "create", "feat"]);
        let point = self.points(&self.at(APP));
        point.trim_start_matches("refs/rwv/backup/").to_owned()
    }

    /// The primary's `app`, its branch moved without its files to a commit that
    /// changes `both` and adds `other`.
    pub(super) fn drifted(&self) -> PathBuf {
        let app = common::under(&self.root, APP);
        write(&app, "both", "first\n");
        self.commit(&app, "first");
        let first = self.sb.git_ok(&app, &["rev-parse", "HEAD"]);
        write(&app, "both", "second\n");
        write(&app, "other", "second\n");
        self.commit(&app, "second");
        let second = self.sb.git_ok(&app, &["rev-parse", "HEAD"]);
        let first = ["reset", "-q", "--hard", first.trim()];
        self.sb.git_ok(&app, &first);
        let branch = self.sb.git_ok(&app, &["symbolic-ref", "HEAD"]);
        let without_files = ["update-ref", branch.trim(), second.trim()];
        self.sb.git_ok(&app, &without_files);
        app
    }

    #[cfg(feature = "test-pause")]
    pub(super) fn killed_at(&self, point: &str, at: &Path, args: &[&str]) {
        let rwv = self.sb.rwv_command(at, args);
        let hold = self.root.with_file_name("hold");
        let held = common::pause::Paused::spawn(rwv, point, &hold);
        held.unwrap_or_else(|e| panic!("{point}: {e}")).kill();
    }

    /// `told` says that `nest` stands in the way, and what would be lost with it.
    #[track_caller]
    fn names(&self, told: &Told, nest: &Path, has_commit: bool) {
        let lost = if has_commit { "commits" } else { "files" };
        let words = format!(
            "a repository of its own stands at {}, and its {lost} would be lost; it has to be moved \
             out of the way first",
            nest.display()
        );
        assert_eq!(told.exit, 1, "{}", told.said);
        assert!(told.says(&words), "{words}\n{}", told.said);
        assert_eq!(read(nest, "z"), "mine\n", "{}", told.said);
    }

    /// How many gits `rwv args` starts.
    pub(super) fn gits(&self, at: &Path, args: &[&str]) -> usize {
        let trace = self.root.with_file_name("gits");
        let mut rwv = self.sb.rwv_command(at, args);
        let out = rwv.env("GIT_TRACE2_EVENT", &trace).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let trace = std::fs::read_to_string(trace).unwrap();
        trace.matches("\"event\":\"start\"").count()
    }

    /// Each path the restore point `name` of `repo` holds.
    fn held(&self, repo: &str, name: &str) -> Vec<String> {
        let point = format!("refs/rwv/backup/{name}");
        let listed = self
            .sb
            .git_ok(&self.at(repo), &["ls-tree", "-r", "--name-only", &point]);
        listed.lines().map(str::to_owned).collect()
    }

    pub(super) fn points(&self, clone: &Path) -> String {
        let args = ["for-each-ref", "--format=%(refname)", "refs/rwv/backup/"];
        self.sb.git_ok(clone, &args)
    }
}

pub(super) fn write(at: &Path, file: &str, text: &str) {
    let path = common::under(at, file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

pub(super) fn read(at: &Path, file: &str) -> String {
    std::fs::read_to_string(common::under(at, file)).unwrap_or_else(|_| "(gone)".into())
}

pub(super) const KEPT: &str = "proj--feat/aborted-working-copy";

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

type InPlace = fn(&Weave) -> PathBuf;

/// Where in `app`, which the sync moved, and in `lib`, where it stopped, a
/// repository stands in the way of what abort writes.
const IN_THE_WAY: [(&str, InPlace); 10] = [
    ("a file abort brings back", |weave| {
        weave.at(APP).join("gone")
    }),
    (
        "an ignored folder where abort brings a file back",
        |weave| {
            write(&weave.at(APP), ".gitignore", "gone\n.gitignore\n");
            weave.at(APP).join("gone")
        },
    ),
    ("beside a file abort brings back, in its folder", |weave| {
        weave.at(APP).join("folder/nest")
    }),
    ("a folder abort brings a file back in", |weave| {
        weave.at(APP).join("folder")
    }),
    ("a tracked file", |weave| {
        std::fs::remove_file(weave.at(APP).join("both")).unwrap();
        weave.at(APP).join("both")
    }),
    ("a file taken out of the index", |weave| {
        let app = weave.at(APP);
        weave.sb.git_ok(&app, &["rm", "-q", "--cached", "both"]);
        std::fs::remove_file(app.join("both")).unwrap();
        app.join("both")
    }),
    ("a tracked file of the stopped repo, in a folder", |weave| {
        std::fs::remove_file(weave.at(LIB).join("README")).unwrap();
        weave.at(LIB).join("README/nest")
    }),
    ("a file the stopped rebase brought", |weave| {
        let lib = weave.at(LIB);
        write(&lib, "later", "in the way of what abort brings back\n");
        std::fs::remove_file(lib.join("brought")).unwrap();
        lib.join("brought")
    }),
    ("a file of the stopped repo hidden from git", |weave| {
        let lib = weave.at(LIB);
        let hide = ["update-index", "--assume-unchanged", "README"];
        weave.sb.git_ok(&lib, &hide);
        std::fs::remove_file(lib.join("README")).unwrap();
        lib.join("README")
    }),
    ("a file the stopped rebase had not come to", |weave| {
        weave.at(LIB).join("later")
    }),
];

#[test]
fn abort_stops_before_its_first_write_over_a_repository_in_its_way() {
    for has_commit in [true, false] {
        for (place, make) in IN_THE_WAY {
            let weave = Weave::stopped_sync();
            let nest = make(&weave);
            weave.init(&nest, has_commit);
            let stands = |repo| {
                let head = weave.sb.git_ok(&weave.at(repo), &["rev-parse", "HEAD"]);
                (head, weave.points(&weave.at(repo)))
            };
            let before = [stands(APP), stands(LIB)];

            let told = weave.told(&weave.seat, &["abort"]);

            assert_eq!(told.exit, 1, "{place}:\n{}", told.said);
            weave.names(&told, &nest, has_commit);
            assert_eq!(read(&nest, "z"), "mine\n", "{place}:\n{}", told.said);
            assert_eq!([stands(APP), stands(LIB)], before, "{place}");

            let elsewhere = weave.seat.with_file_name("elsewhere");
            std::fs::rename(&nest, &elsewhere).unwrap();
            weave.ends(&weave.seat, &["abort"]);
            assert_eq!(read(&weave.at(APP), "gone"), "once here\n", "{place}");
            assert_eq!(read(&weave.at(LIB), "later"), "later\n", "{place}");
            assert_eq!(read(&elsewhere, "z"), "mine\n");
        }
    }
}

#[test]
fn how_many_files_abort_writes_starts_no_git_more() {
    let gits = |files: usize| {
        let weave = Weave::new();
        let app = weave.at(APP);
        for n in 0..files {
            write(&app, &format!("many/{n}"), "before\n");
        }
        weave.commit(&app, "before");
        write(&weave.at(LIB), "lib.txt", "mine\n");
        weave.commit(&weave.at(LIB), "mine");
        weave.ends(&weave.seat, &["lock", "--commit"]);
        let app = common::under(&weave.root, APP);
        let feat = ["merge", "-q", "--ff-only", "proj--feat"];
        weave.sb.git_ok(&app, &feat);
        weave.sb.git_ok(&app, &["rm", "-qr", "many"]);
        weave.commit(&app, "takes them away");
        let lib = common::under(&weave.root, LIB);
        write(&lib, "lib.txt", "theirs\n");
        weave.commit(&lib, "theirs");
        weave.ends(&weave.root, &["lock", "--commit"]);
        assert_eq!(weave.told(&weave.seat, &["sync"]).exit, 1);
        let gits = weave.gits(&weave.seat, &["abort"]);
        assert_eq!(read(&weave.at(APP), "many/0"), "before\n");
        gits
    };
    assert_eq!(gits(2000), gits(2));
}

#[cfg(feature = "test-pause")]
#[test]
fn a_killed_abort_taken_up_again_stops_over_a_repository_made_since() {
    for has_commit in [false, true] {
        let weave = Weave::stopped_sync();
        weave.killed_at("restore-marked", &weave.seat, &["abort"]);
        let is_marked = |repo: &str| {
            let marker = ["rev-parse", "--git-path", "rwv-marker"];
            let marker = weave.sb.git_ok(&weave.at(repo), &marker);
            weave.at(repo).join(marker.trim()).exists()
        };
        let nest = match (is_marked(APP), is_marked(LIB)) {
            (true, false) => weave.at(APP).join("gone"),
            (false, true) => weave.at(LIB).join("later"),
            both => panic!("{both:?}"),
        };
        weave.init(&nest, has_commit);

        let told = weave.told(&weave.seat, &["abort"]);

        weave.names(&told, &nest, has_commit);
        std::fs::rename(&nest, weave.seat.with_file_name("elsewhere")).unwrap();
        weave.ends(&weave.seat, &["abort"]);
        assert_eq!(read(&weave.at(APP), "gone"), "once here\n");
        assert_eq!(read(&weave.at(LIB), "later"), "later\n");
    }
}

pub(super) const SET_ASIDE: [&str; 4] = ["doctor", "--fix", "--set-aside-edited-drift", APP];

#[test]
fn doctor_sets_no_edits_aside_over_a_repository_in_the_place_of_a_file() {
    for (has_commit, staged) in [(false, false), (true, false), (true, true)] {
        let weave = Weave::new();
        let app = weave.drifted();
        let nest = app.join("both");
        std::fs::remove_file(&nest).unwrap();
        weave.init(&nest, has_commit);
        if staged {
            weave.sb.git_ok(&app, &["add", "-A"]);
        }

        let told = weave.told(&weave.root, &SET_ASIDE);

        weave.names(&told, &nest, has_commit);
        assert_eq!(weave.points(&app), "");
        weave.move_out(&nest);
        weave.told(&weave.root, &SET_ASIDE);
        assert_eq!(read(&app, "both"), "second\n");
        assert_eq!(read(&app, "other"), "second\n");
    }
}

#[test]
fn doctor_sets_edits_aside_beside_a_repository_in_the_place_of_a_file_it_does_not_write() {
    let weave = Weave::new();
    let app = weave.drifted();
    write(&app, "both", "edited\n");
    std::fs::remove_file(app.join("README")).unwrap();
    weave.init(&app.join("README"), true);
    let told = weave.told(&weave.root, &SET_ASIDE);
    assert!(
        told.said.contains("[fixed] core: drift in"),
        "{}",
        told.said
    );
    assert_eq!(read(&app, "both"), "second\n");
    assert_eq!(read(&app.join("README"), "z"), "mine\n");
}

#[cfg(feature = "test-pause")]
#[test]
fn a_killed_set_aside_taken_up_again_stops_over_a_repository_made_since() {
    for point in ["setaside-marked", "setaside-taken-out"] {
        for place in ["both", "other"] {
            let weave = Weave::new();
            let app = weave.drifted();
            write(&app, "both", "edited\n");
            weave.killed_at(point, &weave.root, &SET_ASIDE);
            let nest = app.join(place);
            let _ = std::fs::remove_file(&nest);
            weave.init(&nest, true);

            let told = weave.told(&weave.root, &SET_ASIDE);

            weave.names(&told, &nest, true);
            weave.move_out(&nest);
            let told = weave.told(&weave.root, &SET_ASIDE);
            assert!(!told.said.contains("interrupted"), "{}", told.said);
        }
    }
}

/// The merge of edits stages the clone itself when it is run again.
#[cfg(feature = "test-pause")]
#[test]
fn a_whole_restore_stops_over_a_clone_that_a_killed_merge_of_edits_staged() {
    let weave = Weave::new();
    let app = weave.drifted();
    write(&app, "both", "first\nedited\n");
    let merge = ["doctor", "--fix", "--merge-edited-drift", APP];
    weave.killed_at("carry-writing", &weave.root, &merge);
    let nest = app.join("both");
    std::fs::remove_file(&nest).unwrap();
    weave.init(&nest, true);
    weave.told(&weave.root, &merge);
    let staged = weave.sb.git_ok(&app, &["ls-files", "-s", "both"]);
    assert!(staged.contains("160000"), "{staged}");
    for point in weave.points(&app).lines() {
        let point = point.trim_start_matches("refs/rwv/backup/");
        let whole = ["restore-point", "restore", APP, point, "--whole"];
        let told = weave.told(&weave.root, &whole);
        assert_eq!(read(&nest, "z"), "mine\n", "{}", told.said);
    }
}

#[test]
fn a_deletion_stops_over_a_repository_in_the_place_of_a_tracked_file() {
    for has_commit in [false, true] {
        let weave = Weave::new();
        let nest = weave.at(APP).join("README");
        std::fs::remove_file(&nest).unwrap();
        weave.init(&nest, has_commit);
        let delete = ["workweave", "delete", "feat", "--discard-uncommitted"];
        let told = weave.told(&weave.root, &delete);
        assert_eq!(told.exit, 1, "{}", told.said);
        assert_eq!(read(&nest, "z"), "mine\n", "{}", told.said);
    }
}

#[test]
fn a_restore_onto_a_repository_inside_is_refused_and_deletes_nothing() {
    let places = [
        ("fresh", "fresh", ""),
        ("fresh/below", "fresh", ""),
        ("below/fresh", "below/fresh/nest", ""),
        ("fresh", "fresh", "fresh\n"),
        ("below/fresh", "below/fresh/nest", "nest\n"),
        ("README", "README", ""),
    ];
    for (has_commit, staged) in [(false, false), (true, false), (true, true)] {
        for (file, nest, ignored) in places {
            let weave = Weave::new();
            let app = weave.at(APP);
            let point = &weave.kept_in_a_point(file);
            let nest = app.join(nest);
            if nest.is_file() {
                std::fs::remove_file(&nest).unwrap();
            }
            let exclude = [
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "info/exclude",
            ];
            std::fs::write(weave.sb.git_ok(&app, &exclude).trim(), ignored).unwrap();
            weave.init(&nest, has_commit);
            if staged {
                weave.sb.git_ok(&app, &["add", "-A"]);
            }

            let whole = ["restore-point", "restore", APP, point];
            let one_path = [&whole[..], &["--", file]].concat();
            for restore in [&whole[..], &one_path] {
                let told = weave.told(&weave.seat, restore);
                weave.names(&told, &nest, has_commit);
            }

            std::fs::remove_dir_all(&nest).unwrap();
            weave.ends(&weave.seat, &one_path);
            assert_eq!(read(&app, file), "kept\n");
        }
    }
}

#[test]
fn a_restore_of_one_path_leaves_a_repository_in_the_place_of_another() {
    let weave = Weave::new();
    let point = weave.kept_in_a_point("other");
    let app = weave.at(APP);
    std::fs::remove_file(app.join("README")).unwrap();
    weave.init(&app.join("README"), true);
    let restore = ["restore-point", "restore", APP, &point, "--", "other"];
    let said = weave.ends(&weave.seat, &restore);
    assert_eq!(read(&app, "other"), "kept\n");
    assert_eq!(read(&app.join("README"), "z"), "mine\n");
    assert!(!said.contains("README"), "{said}");
}

#[test]
fn a_restore_names_each_file_it_does_not_bring_back_for_a_repository_there() {
    let weave = Weave::new();
    let point = weave.kept_in_a_point("other");
    let app = weave.at(APP);
    std::fs::remove_file(app.join("README")).unwrap();
    weave.init(&app.join("README"), true);
    let mut said = String::new();
    for how in [&[][..], &["--whole"]] {
        let restore = [&["restore-point", "restore", APP, &point][..], how].concat();
        said = weave.ends(&weave.seat, &restore);
        assert_eq!(read(&app, "other"), "kept\n");
        let left = "left README: a repository of its own stands there";
        assert!(said.contains(left), "{said}");
        assert_eq!(read(&app.join("README"), "z"), "mine\n");
    }
    let (_, made_since) = said.split_once("is kept as restore point ").unwrap();
    let made_since = made_since.split(' ').next().unwrap();
    let restore = ["restore-point", "restore", APP, made_since, "--whole"];
    let said = weave.ends(&weave.seat, &restore);
    assert!(said.contains("left README: a repository"), "{said}");
    assert_eq!(read(&app.join("README"), "z"), "mine\n");
}

#[test]
fn a_restore_is_refused_over_no_repository_that_a_named_path_only_leads_to() {
    let cases = [
        ("other", "nest", &["--", "."][..]),
        ("other", "nest", &["--", "./other"]),
        ("folder/other", "folder/nest", &["--", "folder"]),
        ("folder/other", "folder/nest", &["--", "folder/"]),
        ("other", "README", &["--next-commit", "--", "README"]),
    ];
    for (file, nest, named) in cases {
        let weave = Weave::new();
        let point = weave.kept_in_a_point(file);
        let nest = weave.at(APP).join(nest);
        let _ = std::fs::remove_file(&nest);
        weave.init(&nest, true);
        let restore = [&["restore-point", "restore", APP, &point][..], named].concat();
        let told = weave.told(&weave.seat, &restore);
        assert!(
            !told.said.contains("out of the way"),
            "{named:?}: {}",
            told.said
        );
        assert_eq!(told.exit, 0, "{named:?}: {}", told.said);
        assert_eq!(read(&nest, "z"), "mine\n");
    }
}

#[test]
fn a_restore_of_what_the_index_holds_too_is_refused_where_a_repository_took_its_place() {
    let weave = Weave::new();
    let point = weave.kept_in_a_point("README");
    let app = weave.at(APP);
    write(&app, "README", "kept\n");
    weave.commit(&app, "the same");
    let nest = app.join("README");
    std::fs::remove_file(&nest).unwrap();
    weave.init(&nest, true);
    let restore = ["restore-point", "restore", APP, &point, "--", "README"];
    let told = weave.told(&weave.seat, &restore);
    weave.names(&told, &nest, true);
}

#[cfg(target_os = "linux")]
#[test]
fn a_restore_ends_beside_a_tracked_file_whose_name_is_not_utf8() {
    use std::os::unix::ffi::OsStrExt;
    let weave = Weave::new();
    let point = weave.kept_in_a_point("README");
    let app = weave.at(APP);
    let name = std::ffi::OsStr::from_bytes(b"caf\xe9");
    std::fs::write(app.join(name), "latin\n").unwrap();
    weave.commit(&app, "latin");
    weave.ends(&weave.seat, &["restore-point", "restore", APP, &point]);
    assert_eq!(read(&app, "README"), "kept\n");
}

#[cfg(feature = "test-pause")]
#[test]
fn a_killed_restore_run_again_stops_over_a_repository_made_since() {
    for point in ["restorebackup-kept", "restorebackup-marked"] {
        for file in ["fresh", "README"] {
            for has_commit in [false, true] {
                let weave = Weave::new();
                let kept = weave.kept_in_a_point(file);
                let restore = ["restore-point", "restore", APP, &kept];
                weave.killed_at(point, &weave.seat, &restore);
                let nest = weave.at(APP).join(file);
                let _ = std::fs::remove_file(&nest);
                weave.init(&nest, has_commit);

                let told = weave.told(&weave.seat, &restore);

                weave.names(&told, &nest, has_commit);
                weave.move_out(&nest);
                weave.told(&weave.seat, &restore);
                weave.ends(&weave.seat, &restore);
                let after = read(&weave.at(APP), file);
                assert_eq!(after, "kept\n", "{point}, {file}");
            }
        }
    }
}

#[test]
fn abort_stops_over_a_clone_staged_in_its_way_and_ends_once_that_has_moved() {
    for (repo, place) in [(APP, "gone"), (LIB, "later"), (LIB, "README")] {
        let weave = Weave::stopped_sync();
        let nest = weave.at(repo).join(place);
        let _ = std::fs::remove_file(&nest);
        weave.stage_clone(&weave.at(repo), &nest);

        let told = weave.told(&weave.seat, &["abort"]);

        weave.names(&told, &nest, true);
        weave.move_out(&nest);
        weave.ends(&weave.seat, &["abort"]);
        assert_eq!(
            read(&weave.at(APP), "gone"),
            "once here\n",
            "{repo} {place}"
        );
        assert_eq!(read(&weave.at(LIB), "later"), "later\n", "{repo} {place}");
    }
}

#[test]
fn abort_ends_over_a_clone_and_a_submodule_staged_out_of_its_way_and_leaves_both() {
    for repo in [APP, LIB] {
        let weave = Weave::stopped_sync();
        let at = weave.at(repo);
        let from = weave.root.with_file_name("from");
        weave.init(&from, true);
        let from = from.to_str().unwrap();
        let file = "protocol.file.allow=always";
        let add = ["-c", file, "submodule", "add", "-q", from, "sub"];
        weave.sb.git_ok(&at, &add);
        write(&at.join("sub"), "new", "mine\n");
        weave.stage_clone(&at, &at.join("nest"));

        weave.ends(&weave.seat, &["abort"]);

        assert_eq!(read(&at.join("nest"), "z"), "mine\n");
        assert_eq!(read(&at.join("sub"), "new"), "mine\n");
        assert_eq!(
            weave.sb.git_ok(&at, &["diff", "--cached", "--name-only"]),
            ""
        );
    }
}

/// A sync that stopped on a conflict in `lib`, once it had taken in a commit
/// that has a submodule at `place` where the seat has the file `both` in `repo`.
fn submodule_taken_in(repo: &str, place: &str) -> Weave {
    let weave = Weave::new();
    let lib = weave.at(LIB);
    let with = common::under(&weave.root, repo);
    write(&weave.at(repo), "both", "first\n");
    weave.commit(&weave.at(repo), "the seat's files");
    let feat = ["merge", "-q", "--ff-only", "proj--feat"];
    weave.sb.git_ok(&with, &feat);
    write(&lib, "lib.txt", "mine\n");
    weave.commit(&lib, "the seat's lib");
    weave.ends(&weave.seat, &["lock", "--commit"]);
    weave.sb.git_ok(&with, &["rm", "-q", "both"]);
    let from = weave.root.with_file_name("from");
    weave.init(&from, true);
    let from = from.to_str().unwrap();
    let file = "protocol.file.allow=always";
    let add = ["-c", file, "submodule", "add", "-q", from, place];
    weave.sb.git_ok(&with, &add);
    weave.commit(&with, "a submodule there");
    let lib = common::under(&weave.root, LIB);
    write(&lib, "lib.txt", "theirs\n");
    weave.commit(&lib, "another lib");
    weave.ends(&weave.root, &["lock", "--commit"]);
    let stopped = weave.told(&weave.seat, &["sync"]);
    assert!(stopped.said.contains("conflict"), "{}", stopped.said);
    weave
}

#[test]
fn abort_puts_the_file_back_where_the_operation_brought_a_submodule() {
    for repo in [APP, LIB] {
        let weave = submodule_taken_in(repo, "both");
        let sub = weave.fill(repo, "both");
        write(&sub, "z", "edited\n");

        let told = weave.told(&weave.seat, &["abort"]);

        assert_eq!(told.exit, 1, "{}", told.said);
        let words = format!("the submodule at {} has edits or new files", sub.display());
        assert!(told.says(&words), "{}", told.said);
        assert_eq!(read(&sub, "z"), "edited\n");
        write(&sub, ".gitignore", ".env\n");
        write(&sub, ".env", "mine\n");
        let told = weave.told(&weave.seat, &["abort"]);
        for words in [
            "(z, .gitignore), and they would be lost; commit them there",
            "its ignored files (.env) would be lost too: move away what you need",
            "(z, .gitignore), or move them away; move away what you need of its ignored files (.env)",
        ] {
            assert!(told.said.contains(words), "{}", told.said);
        }
        weave.commit(&sub, "the person's");

        let told = weave.told(&weave.seat, &["abort"]);

        assert_eq!(told.exit, 1, "{}", told.said);
        assert!(told.said.contains("only: 1 (.env)"), "{}", told.said);
        assert_eq!(read(&sub, ".env"), "mine\n");
        weave.runs_as_told(&told.said, "this deletes the rest: ", &sub);
        weave.ends(&weave.seat, &["abort"]);
        assert_eq!(read(&weave.at(repo), "both"), "first\n");
    }
}

#[test]
fn abort_stops_over_a_clone_in_the_place_of_a_submodule() {
    for repo in [APP, LIB] {
        let weave = submodule_taken_in(repo, "both");
        let nest = weave.fill(repo, "both");
        std::fs::remove_dir_all(&nest).unwrap();
        weave.init(&nest, true);
        let told = weave.told(&weave.seat, &["abort"]);
        weave.names(&told, &nest, true);
        weave.move_out(&nest);
        weave.ends(&weave.seat, &["abort"]);
        assert_eq!(read(&weave.at(repo), "both"), "first\n");
    }
}

#[test]
fn abort_ends_over_a_clone_added_as_a_submodule_once_its_commits_have_moved_as_told() {
    let weave = Weave::stopped_sync();
    let app = weave.at(APP);
    weave.init(&app.join("gone"), true);
    weave
        .sb
        .git_ok(&app, &["submodule", "add", "-q", "./gone", "gone"]);
    let told = weave.told(&weave.seat, &["abort"]);
    assert_eq!(told.exit, 1, "{}", told.said);
    weave.runs_as_told(&told.said, "around it: ", &app);
    weave.ends(&weave.seat, &["abort"]);
    assert_eq!(read(&app, "gone"), "once here\n");
    let module = ["rev-parse", "--git-path", "modules/gone/refs/heads"];
    let module = app.join(weave.sb.git_ok(&app, &module).trim());
    assert_eq!(module.read_dir().unwrap().count(), 1);
}

/// The operation turned the file `both` into a folder with a submodule in it.
#[test]
fn abort_stops_over_a_repository_around_a_submodule() {
    let weave = submodule_taken_in(APP, "both/sub");
    let nest = weave.at(APP).join("both");
    weave.init(&nest, true);
    let told = weave.told(&weave.seat, &["abort"]);
    weave.names(&told, &nest, true);
}

#[test]
fn abort_stops_over_a_bare_repository_and_over_a_worktree_of_the_persons() {
    let weave = Weave::stopped_sync();
    let app = weave.at(APP);
    let from = weave.root.with_file_name("from");
    weave.init(&from, true);
    let nest = app.join("gone");
    let (from, to) = (from.to_str().unwrap(), nest.to_str().unwrap());
    weave.sb.git_ok(&app, &["clone", "-q", "--bare", from, to]);
    let told = weave.told(&weave.seat, &["abort"]);
    assert!(
        told.said.contains("its commits would be lost"),
        "{}",
        told.said
    );
    assert!(nest.join("HEAD").exists(), "{}", told.said);
    weave.move_out(&nest);

    let worktree = ["worktree", "add", "-q", "--detach", to];
    weave.sb.git_ok(&app, &worktree);
    let told = weave.told(&weave.seat, &["abort"]);
    assert!(
        told.said.contains("its files would be lost"),
        "{}",
        told.said
    );
    assert!(nest.join("README").exists(), "{}", told.said);
}

/// What a commit has at `sub`.
#[derive(Clone, Copy, Debug)]
enum AtSub {
    First,
    Second,
    File,
    Nothing,
}

/// The primary's `app` drifted from a commit that has `first` at `sub` to one
/// that has `second` there, `both` edited; its submodule stands at `sub`, with an
/// edit and an ignored file in it.
fn drifted_over_a_submodule(weave: &Weave, first: AtSub, second: AtSub) -> (PathBuf, PathBuf) {
    let app = common::under(&weave.root, APP);
    let sub = submodule_with_two_commits(weave, &app);
    let rev = |at: &Path, name: &str| weave.sb.git_ok(at, &["rev-parse", name]).trim().to_owned();
    let mut commits = Vec::new();
    for (text, stands) in [("first\n", first), ("second\n", second)] {
        write(&app, "both", text);
        weave.sb.git_ok(&app, &["add", "both"]);
        let entry = match stands {
            AtSub::First => format!("160000,{},sub", rev(&sub, "HEAD~1")),
            AtSub::Second => format!("160000,{},sub", rev(&sub, "HEAD")),
            AtSub::File => format!("100644,{},sub", rev(&app, ":both")),
            AtSub::Nothing => String::new(),
        };
        let records = match stands {
            AtSub::Nothing => vec!["update-index", "--force-remove", "sub"],
            _ => vec!["update-index", "--add", "--cacheinfo", &entry],
        };
        weave.sb.git_ok(&app, &records);
        weave.sb.git_ok(&app, &["commit", "-qm", text.trim()]);
        commits.push(rev(&app, "HEAD"));
    }
    weave.sb.git_ok(&app, &["reset", "-q", &commits[0]]);
    let branch = weave.sb.git_ok(&app, &["symbolic-ref", "HEAD"]);
    weave
        .sb
        .git_ok(&app, &["update-ref", branch.trim(), &commits[1]]);
    weave.sb.git_ok(&sub, &["checkout", "-q", "HEAD~1"]);
    write(&app, "both", "edited\n");
    write(&sub, "z", "edited\n");
    write(&sub, ".env", "mine\n");
    (app, sub)
}

/// The submodule `sub` of `repo`, committed there at the second of its commits.
fn submodule_with_two_commits(weave: &Weave, repo: &Path) -> PathBuf {
    let from = weave.root.with_file_name("two");
    weave.init(&from, true);
    write(&from, ".gitignore", ".env\n");
    weave.commit(&from, "ignores one");
    let add = ["-c", "protocol.file.allow=always", "submodule", "add", "-q"];
    let add = [&add[..], &[from.to_str().unwrap(), "sub"]].concat();
    write(&from, "more", "more\n");
    weave.commit(&from, "more");
    weave.sb.git_ok(repo, &add);
    weave.commit(repo, "a submodule");
    repo.join("sub")
}

#[track_caller]
fn stands_with_its_files(sub: &Path, said: &str) {
    assert_eq!(read(sub, "z"), "edited\n", "{said}");
    assert_eq!(read(sub, ".env"), "mine\n", "{said}");
}

#[test]
fn doctor_sets_edits_aside_over_a_submodule_whose_folder_the_move_leaves() {
    for second in [AtSub::Second, AtSub::Nothing] {
        let weave = Weave::new();
        let (app, sub) = drifted_over_a_submodule(&weave, AtSub::First, second);

        let told = weave.told(&weave.root, &SET_ASIDE);

        assert!(
            told.said.contains("[fixed] core: drift in"),
            "{second:?}: {}",
            told.said
        );
        assert_eq!(read(&app, "both"), "second\n", "{second:?}: {}", told.said);
        stands_with_its_files(&sub, &told.said);
    }
}

#[test]
fn doctor_sets_no_edits_aside_where_a_file_takes_a_submodules_place() {
    let weave = Weave::new();
    let (app, sub) = drifted_over_a_submodule(&weave, AtSub::First, AtSub::File);
    for (edited, words) in [
        (true, "has edits or new files that no commit holds (z)"),
        (false, "ignored ones only: 1 (.env)"),
    ] {
        if !edited {
            write(&sub, "z", "mine\n");
        }
        let told = weave.told(&weave.root, &SET_ASIDE);
        assert!(told.said.contains(words), "{}", told.said);
        assert_eq!(read(&sub, ".env"), "mine\n");
        assert_eq!(read(&app, "both"), "edited\n");
    }
}

#[test]
fn a_restore_ends_over_a_submodule_whose_folder_it_leaves() {
    for goes in [false, true] {
        let weave = Weave::new();
        let (app, sub) = drifted_over_a_submodule(&weave, AtSub::First, AtSub::Second);
        if goes {
            let goes = ["update-index", "--force-remove", "sub"];
            weave.sb.git_ok(&app, &goes);
        }
        let whole = restore_of_the_edits_set_aside(&weave, &app, &sub);

        let told = weave.told(&weave.root, &whole.each_ref().map(String::as_str));

        assert_eq!(told.exit, 0, "{goes}: {}", told.said);
        assert_eq!(read(&app, "both"), "edited\n", "{goes}: {}", told.said);
        stands_with_its_files(&sub, &told.said);
        let recorded = weave.sb.git_ok(&app, &["ls-files", "sub"]);
        assert_eq!(recorded.is_empty(), goes, "{recorded}");
    }
}

#[test]
fn a_restore_is_refused_where_a_file_takes_a_submodules_place() {
    let weave = Weave::new();
    let (app, sub) = drifted_over_a_submodule(&weave, AtSub::File, AtSub::Second);
    let whole = restore_of_the_edits_set_aside(&weave, &app, &sub);
    write(&sub, "z", "mine\n");
    let told = weave.told(&weave.root, &whole.each_ref().map(String::as_str));
    assert_eq!(told.exit, 1, "{}", told.said);
    assert!(told.said.contains("only: 1 (.env)"), "{}", told.said);
    assert_eq!(read(&sub, ".env"), "mine\n");
    assert_eq!(read(&app, "both"), "second\n");
}

/// Sets the edits of `app` aside with `sub` out of the way, and gives the restore
/// of all they were.
fn restore_of_the_edits_set_aside(weave: &Weave, app: &Path, sub: &Path) -> [String; 5] {
    let aside = weave.root.with_file_name("aside");
    std::fs::rename(sub, &aside).unwrap();
    weave.sb.git_ok(app, &["checkout-index", "-f", "-a"]);
    write(app, "both", "edited\n");
    let told = weave.told(&weave.root, &SET_ASIDE);
    assert_eq!(read(app, "both"), "second\n", "{}", told.said);
    let _ = std::fs::remove_dir(sub);
    std::fs::rename(&aside, sub).unwrap();
    let point = weave.points(app);
    let point = point.trim_start_matches("refs/rwv/backup/");
    ["restore-point", "restore", APP, point, "--whole"].map(str::to_owned)
}

#[test]
fn abort_ends_over_a_submodule_whose_recorded_commit_the_operation_moved() {
    let weave = Weave::new();
    let (app, lib) = (
        common::under(&weave.root, APP),
        common::under(&weave.root, LIB),
    );
    let sub = submodule_with_two_commits(&weave, &app);
    weave.sb.git_ok(&sub, &["checkout", "-q", "HEAD~1"]);
    weave.commit(&app, "the first of them");
    weave.ends(&weave.root, &["lock", "--commit"]);
    weave.ends(&weave.seat, &["sync"]);
    let sub_there = weave.fill(APP, "sub");
    write(&weave.at(LIB), "lib.txt", "mine\n");
    weave.commit(&weave.at(LIB), "the seat's lib");
    weave.ends(&weave.seat, &["lock", "--commit"]);
    weave.sb.git_ok(&sub, &["checkout", "-q", "-"]);
    weave.commit(&app, "the second of them");
    write(&lib, "lib.txt", "theirs\n");
    weave.commit(&lib, "another lib");
    weave.ends(&weave.root, &["lock", "--commit"]);
    let stopped = weave.told(&weave.seat, &["sync"]);
    assert!(stopped.said.contains("conflict"), "{}", stopped.said);
    write(&sub_there, "z", "edited\n");
    write(&sub_there, ".env", "mine\n");

    let said = weave.ends(&weave.seat, &["abort"]);

    stands_with_its_files(&sub_there, &said);
}

#[test]
fn abort_ends_over_a_submodule_the_operation_brought_where_nothing_was() {
    let weave = submodule_taken_in(APP, "sub");
    let sub = weave.fill(APP, "sub");
    write(&sub, "z", "edited\n");
    write(&sub, ".gitignore", ".env\n");
    write(&sub, ".env", "mine\n");

    let said = weave.ends(&weave.seat, &["abort"]);

    stands_with_its_files(&sub, &said);
    assert_eq!(read(&weave.at(APP), "both"), "first\n");
}
