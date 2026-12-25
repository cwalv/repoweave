use super::along::Moved;
use super::converting_tests::{commit_all, files, git, note_of, Repo, ATTRIBUTES};
use super::engine::Session;
use super::file_reads::count;
use super::moved_elsewhere_tests::jj_command::jj_workspace;
use super::sparse_tests::{changed_by_jj, face};
use super::write_tests::{killed_at, meanwhile, part, STEPS};
use super::JjVcs;
use crate::alignment::Departure;
use crate::share::{FilePrimitives as _, Filesystem};
use crate::symlink::LinkTarget;
use crate::vcs::{
    Birth, BringTo, CheckoutFiles, CommitId, Holding, Placed, Placer, Placing, ResolvedRevisionId,
    ShareableFile, Vcs as _,
};
use jj_lib::local_working_copy::LocalWorkingCopy;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Only a file that stands as git stores it is taken from a sibling.
fn pinned(config: &[(&str, &str)], attributes: &str) -> Repo {
    let settings = [&crate::git::LineEndings::VERBATIM[..], config].concat();
    Repo::new(&settings, attributes)
}

/// Places each file the checkout at `source` holds, by `how`.
struct From<'a> {
    source: &'a Path,
    how: &'a dyn Fn(&Path, &Path) -> std::io::Result<()>,
    held: Vec<String>,
}

fn copied(from: &Path, to: &Path) -> std::io::Result<()> {
    if to.symlink_metadata().is_ok() {
        return Err(std::io::ErrorKind::AlreadyExists.into());
    }
    std::fs::copy(from, to).map(drop)
}

/// As macOS clones a file. git reads one dated as late as its index anyway, and
/// one with an earlier time not.
fn copied_with_its_time(from: &Path, to: &Path) -> std::io::Result<()> {
    copied(from, to)?;
    date(to, from.metadata()?.modified()?);
    Ok(())
}

fn linked(from: &Path, to: &Path) -> std::io::Result<()> {
    Filesystem.hardlink(from, to)
}

impl<'a> From<'a> {
    fn new(source: &'a Path, how: &'a dyn Fn(&Path, &Path) -> std::io::Result<()>) -> Self {
        Self {
            source,
            how,
            held: Vec::new(),
        }
    }
}

impl Placer for From<'_> {
    fn plan(
        &mut self,
        _dest: &Path,
        wanted: &[&ShareableFile],
        _placing: Placing,
        holding: &Holding<'_>,
    ) {
        let held = holding(self.source, wanted).unwrap();
        self.held = held.into_iter().map(|file| file.path).collect();
    }

    fn place(&mut self, dest: &Path, path: &str, _placing: Placing) -> bool {
        if !self.held.iter().any(|held| held == path) {
            return false;
        }
        let (from, to) = (self.source.join(path), dest.join(path));
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        (self.how)(&from, &to).is_ok()
    }
}

fn born(store: &Path, dir: &Path, at: &CommitId, placer: &mut From<'_>) -> Placed {
    let store = JjVcs.open_store(store).unwrap();
    let at = ResolvedRevisionId::from_canonical(at.clone(), None);
    let files = CheckoutFiles::Placed(placer);
    let linked = store.linked().unwrap();
    let born = linked.create_checkout(dir, Birth::Detached(&at), files, None);
    born.unwrap().placed.unwrap()
}

fn detach(dir: &Path, at: &CommitId) {
    let checkout = JjVcs.open(dir).unwrap();
    let to = BringTo::Detach {
        at: at.clone(),
        departure: Departure::granted(),
    };
    let plan = checkout.plan_bring(&checkout.view().unwrap(), to).unwrap();
    checkout.bring(plan, None).unwrap();
}

fn place(dir: &Path, only: &[&str], placer: &mut From<'_>) -> Placed {
    let only: Vec<String> = only.iter().map(|path| (*path).to_owned()).collect();
    JjVcs.open(dir).unwrap().place(placer, &only).unwrap().0
}

fn put(dir: &Path, path: &str, bytes: &[u8]) {
    let at = dir.join(path);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, bytes).unwrap();
}

/// Every file and link below `dir` but those of git and jj.
fn on_disk(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        if [".git", ".jj"].iter().any(|own| entry.file_name() == *own) {
            continue;
        }
        match entry.file_type().unwrap().is_dir() {
            true => found.extend(on_disk(&entry.path())),
            false => found.push(entry.path()),
        }
    }
    found
}

/// The files jj reads at its next command, for what it recorded of them.
fn read_next_by_jj(dir: &Path) -> Vec<String> {
    let millis = |at: &Path| {
        let written = at.symlink_metadata().unwrap().modified().unwrap();
        let since = written.duration_since(std::time::UNIX_EPOCH).unwrap();
        i64::try_from(since.as_millis()).unwrap()
    };
    let ws = jj_workspace(dir);
    let local: &LocalWorkingCopy = ws.working_copy().downcast_ref().unwrap();
    let recorded_at = millis(&dir.join(".jj/working_copy/tree_state"));
    let states = local.file_states().unwrap();
    let mut found = Vec::new();
    for (path, state) in states {
        let at = dir.join(path.as_internal_file_string());
        let meta = at.symlink_metadata().unwrap();
        if meta.is_dir() {
            continue;
        }
        let as_recorded = state.mtime.0 == millis(&at) && state.size == meta.len();
        if !as_recorded || state.mtime.0 >= recorded_at {
            found.push(path.as_internal_file_string().to_owned());
        }
    }
    found
}

/// Neither git nor jj finds an edit in `dir`, nor has a file to read for it.
fn assert_settled(dir: &Path, case: &str) {
    assert_eq!(read_next_by_jj(dir), [""; 0], "{case}");
    assert_eq!(git(dir, &["diff-files", "--name-only"]), "", "{case}");
    assert_eq!(git(dir, &["status", "--porcelain"]), "", "{case}");
    assert_eq!(changed_by_jj(dir), [""; 0], "{case}");
}

#[test]
fn a_new_checkout_takes_from_its_sibling_each_file_written_as_git_stores_it() {
    let repo = pinned(&[], ATTRIBUTES);
    put(&repo.dir, ".gitignore", b"*.log\n");
    put(&repo.dir, "deep/kept.log", b"ignored, and tracked\n");
    put(&repo.dir, "run.sh", b"#!/bin/sh\n");
    let executable = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(repo.dir.join("run.sh"), executable).unwrap();
    let link = repo.dir.join("link");
    let kind = LinkTarget::on_disk(&repo.dir.join("f.txt"));
    crate::symlink::create(Path::new("f.txt"), &link, kind).unwrap();
    git(&repo.dir, &["add", "-f", "deep/kept.log"]);
    let nested = format!("160000,{},nested", repo.two.as_str());
    git(
        &repo.dir,
        &["update-index", "--add", "--cacheinfo", &nested],
    );
    std::fs::create_dir(repo.dir.join("nested")).unwrap();
    let at = commit_all(&repo.dir, "more");
    put(&repo.dir, "run.sh", b"#!/bin/sh\necho edited\n");
    put(&repo.dir, "f.crlf", b"first\ntwo\n");
    let [new, by_git] = ["new", "by-git"].map(|name| repo.dir.with_file_name(name));

    let placed = born(&repo.dir, &new, &at, &mut From::new(&repo.dir, &copied));

    let whole = [".gitattributes", ".gitignore", "deep/kept.log", "f.txt"];
    assert_eq!(placed.kept, whole);
    assert_eq!(placed.kept.len() + placed.written, on_disk(&new).len());
    let to = by_git.to_str().unwrap();
    git(
        &repo.dir,
        &["worktree", "add", "-q", "--detach", to, "HEAD"],
    );
    for file in on_disk(&by_git) {
        let ours = new.join(file.strip_prefix(&by_git).unwrap());
        assert_eq!(std::fs::read(&ours).unwrap(), std::fs::read(&file).unwrap());
        let mode = |at: &Path| at.symlink_metadata().unwrap().mode() & 0o111;
        assert_eq!(mode(&ours), mode(&file), "{}", ours.display());
    }
    assert_eq!(on_disk(&new).len(), on_disk(&by_git).len());
    assert!(new.join("nested").is_dir());
    assert_settled(&new, "born");
}

#[test]
fn a_checkout_all_of_whose_files_are_placed_is_settled_too() {
    let repo = pinned(&[], "f.* -text\n");
    let new = repo.dir.with_file_name("new");
    let placed = born(
        &repo.dir,
        &new,
        &repo.two,
        &mut From::new(&repo.dir, &copied),
    );
    assert_eq!((placed.kept.len(), placed.written), (5, 0));
    assert_settled(&new, "born");
}

/// Have git find every file in `dir` clean by its stat data alone.
fn settle(dir: &Path) {
    let earlier = std::time::SystemTime::now() - Duration::from_secs(3600);
    for (name, _) in files("") {
        date(&dir.join(name), earlier);
    }
    date(&dir.join(".gitattributes"), earlier);
    git(dir, &["update-index", "-q", "--refresh"]);
}

fn date(at: &Path, time: std::time::SystemTime) {
    let file = std::fs::File::options().write(true).open(at).unwrap();
    file.set_modified(time).unwrap();
}

/// Write `text` into the file at `at` where it stands, later than any stat data
/// taken of it, and give it back the time it had.
fn edit_with_its_time_put_back(at: &Path, text: &str) {
    let was = at.metadata().unwrap();
    assert_eq!(was.len(), text.len() as u64);
    std::thread::sleep(Duration::from_millis(30));
    std::fs::write(at, text).unwrap();
    date(at, was.modified().unwrap());
    let now = at.metadata().unwrap();
    let of = |meta: &std::fs::Metadata| (meta.ino(), meta.mtime(), meta.mtime_nsec(), meta.len());
    assert_eq!(of(&now), of(&was));
}

#[test]
fn a_clean_siblings_files_are_placed_unread_and_each_read_by_jj_alone() {
    for how in [copied, linked] {
        let repo = pinned(&[], "f.* -text\n");
        settle(&repo.dir);
        let new = repo.dir.with_file_name("new");
        let mut placer = From::new(&repo.dir, &how);

        let (placed, read) = count::during(|| born(&repo.dir, &new, &repo.two, &mut placer));

        assert_eq!((placed.kept.len(), placed.written), (5, 0));
        assert_eq!(read, Vec::<PathBuf>::new());
        assert_settled(&new, "born");
    }
}

#[test]
fn an_edit_of_a_placed_file_before_the_index_is_written_shows_with_its_time_put_back() {
    let repo = pinned(&[], "f.* -text\n");
    settle(&repo.dir);
    let new = repo.dir.with_file_name("new");
    let edited = new.join("f.txt");
    let saves = edited.clone();
    meanwhile("store-files-placed", move || {
        edit_with_its_time_put_back(&saves, "FIRST\ntwo\n");
        Ok(())
    });

    let mut placer = From::new(&repo.dir, &copied_with_its_time);
    born(&repo.dir, &new, &repo.two, &mut placer);

    assert_eq!(std::fs::read(&edited).unwrap(), b"FIRST\ntwo\n");
    assert_eq!(git(&new, &["status", "--porcelain"]), " M f.txt");
}

#[test]
fn another_link_made_to_a_placed_file_costs_one_reading_of_it() {
    let repo = pinned(&[], "f.* -text\n");
    settle(&repo.dir);
    let new = repo.dir.with_file_name("new");
    let shared = new.join("f.txt");
    let [from, to] = [shared.clone(), repo.dir.with_file_name("another")];
    meanwhile("store-files-placed", move || {
        std::thread::sleep(Duration::from_millis(30));
        linked(&from, &to).unwrap();
        Ok(())
    });
    let mut placer = From::new(&repo.dir, &linked);

    let (placed, read) = count::during(|| born(&repo.dir, &new, &repo.two, &mut placer));

    assert_eq!((placed.kept.len(), placed.written), (5, 0));
    assert_eq!(read, [shared]);
    assert_settled(&new, "born");
}

#[test]
fn a_sibling_that_hides_an_edit_from_git_lends_none_of_it_and_keeps_it() {
    let edits: [(&str, Option<&str>, &str); 3] = [
        ("false", None, "FIRST\ntwo\n"),
        ("true", Some("--assume-unchanged"), "mine\n"),
        ("true", Some("--skip-worktree"), "mine\n"),
    ];
    for (trust_ctime, mark, edit) in edits {
        let case = mark.unwrap_or("its time put back");
        for how in [copied, linked] {
            let repo = pinned(&[("core.trustctime", trust_ctime)], "f.* -text\n");
            settle(&repo.dir);
            let theirs = repo.dir.join("f.txt");
            match mark {
                Some(mark) => {
                    git(&repo.dir, &["update-index", mark, "f.txt"]);
                    std::fs::write(&theirs, edit).unwrap();
                }
                None => edit_with_its_time_put_back(&theirs, edit),
            }
            assert_eq!(git(&repo.dir, &["status", "--porcelain"]), "", "{case}");
            let new = repo.dir.with_file_name("new");
            let ino = theirs.metadata().unwrap().ino();

            born(&repo.dir, &new, &repo.two, &mut From::new(&repo.dir, &how));

            assert_eq!(
                std::fs::read(new.join("f.txt")).unwrap(),
                b"first\ntwo\n",
                "{case}"
            );
            assert_eq!(std::fs::read_to_string(&theirs).unwrap(), edit, "{case}");
            assert_eq!(theirs.metadata().unwrap().ino(), ino, "{case}");
            assert_settled(&new, case);
        }
    }
}

#[test]
fn a_bit_git_was_told_to_ignore_is_not_taken_from_a_sibling() {
    let repo = pinned(&[("core.fileMode", "false")], "f.* -text\n");
    let theirs = repo.dir.join("f.txt");
    std::fs::set_permissions(&theirs, std::fs::Permissions::from_mode(0o755)).unwrap();
    settle(&repo.dir);
    let new = repo.dir.with_file_name("new");

    born(
        &repo.dir,
        &new,
        &repo.two,
        &mut From::new(&repo.dir, &copied),
    );

    let mode = |at: &Path| at.metadata().unwrap().mode() & 0o111;
    assert_eq!(mode(&new.join("f.txt")), 0);
    assert_eq!(mode(&theirs), 0o111);
    assert_settled(&new, "born");
}

#[test]
fn a_sibling_saved_as_it_is_placed_from_lends_nothing_and_keeps_its_edit() {
    let repo = pinned(&[], ATTRIBUTES);
    let new = repo.dir.with_file_name("new");
    let saved_then_copied = |from: &Path, to: &Path| {
        if from.ends_with("f.txt") {
            std::fs::write(from, "saved meanwhile\n")?;
        }
        copied(from, to)
    };
    let mut placer = From::new(&repo.dir, &saved_then_copied);

    let placed = born(&repo.dir, &new, &repo.two, &mut placer);

    assert_eq!(placed.kept, [".gitattributes"]);
    assert_eq!(placed.written, files("").len());
    for (name, bytes) in files("two") {
        // Which end of UTF-16 comes first is the platform's iconv's to say.
        if name != "f.u16" {
            assert_eq!(std::fs::read(new.join(name)).unwrap(), bytes, "{name}");
        }
    }
    let edit = std::fs::read_to_string(repo.dir.join("f.txt")).unwrap();
    assert_eq!(edit, "saved meanwhile\n");
    assert_settled(&new, "born");
}

#[test]
fn a_file_a_commit_has_in_jjs_own_directory_is_never_placed_there() {
    let repo = pinned(&[], ATTRIBUTES);
    let blob = git(&repo.dir, &["rev-parse", "HEAD:f.txt"]);
    let theirs = format!("100644,{blob},.jj/theirs");
    git(
        &repo.dir,
        &["update-index", "--add", "--cacheinfo", &theirs],
    );
    git(&repo.dir, &["commit", "-q", "-m", "a file of jj's"]);
    let at = CommitId::parse(&git(&repo.dir, &["rev-parse", "HEAD"])).unwrap();
    put(&repo.dir, ".jj/theirs", b"first\ntwo\n");
    let new = repo.dir.with_file_name("new");
    let how = |from: &Path, to: &Path| {
        assert!(!to.ends_with(".jj/theirs"), "placed {}", to.display());
        copied(from, to)
    };
    let mut placer = From::new(&repo.dir, &how);
    let store = JjVcs.open_store(&repo.dir).unwrap();
    let at = ResolvedRevisionId::from_canonical(at, None);
    let files = CheckoutFiles::Placed(&mut placer);
    let linked = store.linked().unwrap();
    let born = linked.create_checkout(&new, Birth::Detached(&at), files, None);
    assert!(born.is_err(), "{born:?}");
}

#[test]
fn a_move_shares_what_it_rewrote_again_and_leaves_an_edit() {
    let repo = pinned(&[], ATTRIBUTES);
    let new = repo.dir.with_file_name("new");
    born(
        &repo.dir,
        &new,
        &repo.one,
        &mut From::new(&repo.dir, &copied),
    );
    detach(&new, &repo.two);
    let changed = ["f.crlf", "f.lfs", "f.txt", "f.u16"];

    let placed = place(&new, &changed, &mut From::new(&repo.dir, &linked));

    assert_eq!((placed.kept, placed.written), (vec!["f.txt".to_owned()], 3));
    let file = |dir: &Path| dir.join("f.txt").metadata().unwrap().ino();
    assert_eq!(file(&new), file(&repo.dir));
    assert_settled(&new, "moved");

    std::fs::remove_file(new.join("f.txt")).unwrap();
    put(&new, "f.txt", b"mine\n");
    let placed = place(&new, &changed, &mut From::new(&repo.dir, &linked));
    assert_eq!((placed.kept.len(), placed.written), (0, 4));
    assert_eq!(std::fs::read(new.join("f.txt")).unwrap(), b"mine\n");
}

#[test]
fn a_file_to_be_placed_over_another_that_holds_something_else_is_left_out() {
    let repo = pinned(&[], ATTRIBUTES);
    let new = repo.dir.with_file_name("new");
    born(
        &repo.dir,
        &new,
        &repo.two,
        &mut From::new(&repo.dir, &copied),
    );
    let other = |_: &Path, to: &Path| std::fs::write(to, "something else\n");

    let placed = place(&new, &["f.txt"], &mut From::new(&repo.dir, &other));

    assert_eq!((placed.kept.len(), placed.written), (0, 1));
    assert_eq!(std::fs::read(new.join("f.txt")).unwrap(), b"first\ntwo\n");
    assert_settled(&new, "placed over");
}

#[test]
fn no_write_goes_through_a_file_shared_by_link() {
    for file_mode in ["true", "false"] {
        let repo = pinned(&[("core.fileMode", file_mode)], "f.* -text\n");
        let staged = ["update-index", "--chmod=+x", "f.txt"];
        git(&repo.dir, &staged);
        git(&repo.dir, &["commit", "-q", "-m", "executable"]);
        let executable = CommitId::parse(&git(&repo.dir, &["rev-parse", "HEAD"])).unwrap();
        git(&repo.dir, &["reset", "-q", "--hard", repo.two.as_str()]);
        for (name, _) in files("") {
            let read_only = std::fs::Permissions::from_mode(0o444);
            std::fs::set_permissions(repo.dir.join(name), read_only).unwrap();
        }
        let shared = || -> Vec<_> {
            let of = |(name, _): (&str, Vec<u8>)| {
                let at = repo.dir.join(name);
                let meta = at.metadata().unwrap();
                (meta.ino(), meta.mode(), std::fs::read(&at).unwrap())
            };
            files("").into_iter().map(of).collect()
        };
        let before = shared();
        let new = repo.dir.with_file_name("new");
        let two = &repo.two;
        let placed = born(&repo.dir, &new, two, &mut From::new(&repo.dir, &linked));
        assert!(placed.kept.iter().any(|path| path == "f.txt"), "{placed:?}");
        for at in [&executable, two, &repo.one, two] {
            detach(&new, at);
            assert_eq!(shared(), before, "core.fileMode {file_mode}, to {at}");
            place(&new, &["f.txt"], &mut From::new(&repo.dir, &linked));
            let mode = new.join("f.txt").metadata().unwrap().mode();
            assert_eq!(mode & 0o111 != 0, *at == executable, "{file_mode}, {at}");
        }
        let index = std::fs::read(new.join("f.txt")).unwrap();
        let checkout = JjVcs.open(&new).unwrap();
        let captured = [(Path::new("f.txt"), &index[..])];
        checkout.discard_captured(&captured).unwrap();
        assert_eq!(shared(), before, "core.fileMode {file_mode}, discarded");
    }
}

#[test]
fn a_sparse_checkout_and_names_one_disk_folds_are_counted_as_the_files_there_are() {
    let repo = pinned(&[], ATTRIBUTES);
    for path in ["in/a", "in/b.crlf", "out/c", "out/d.crlf"] {
        put(&repo.dir, path, format!("{path}\n").as_bytes());
    }
    commit_all(&repo.dir, "directories");
    let blob = git(&repo.dir, &["rev-parse", "HEAD:in/a"]);
    let twin = format!("100644,{blob},IN/A");
    git(&repo.dir, &["update-index", "--add", "--cacheinfo", &twin]);
    git(&repo.dir, &["commit", "-q", "-m", "a twin"]);
    let at = CommitId::parse(&git(&repo.dir, &["rev-parse", "HEAD"])).unwrap();
    let [whole, sparse] = ["whole", "sparse"].map(|name| repo.dir.with_file_name(name));

    let placed = born(&repo.dir, &whole, &at, &mut From::new(&repo.dir, &copied));
    assert!(placed.kept.contains(&"out/c".to_owned()), "{placed:?}");
    assert_eq!(placed.kept.len() + placed.written, on_disk(&whole).len());

    git(
        &repo.dir,
        &["sparse-checkout", "set", "--no-cone", "/*", "!/out/"],
    );
    let placed = born(&repo.dir, &sparse, &at, &mut From::new(&repo.dir, &copied));
    assert!(!sparse.join("out").exists(), "{}", face(&sparse)[0]);
    assert_eq!(placed.kept.len() + placed.written, on_disk(&sparse).len());
}

/// Each file of the fixture in `dir`: which it is, how many names it has, its
/// mode and its content.
fn each_file(dir: &Path) -> Vec<(u64, u64, u32, Vec<u8>)> {
    let of = |(name, _): (&str, Vec<u8>)| {
        let at = dir.join(name);
        let meta = at.metadata().unwrap();
        let content = std::fs::read(&at).unwrap();
        (meta.ino(), meta.nlink(), meta.mode(), content)
    };
    files("").into_iter().map(of).collect()
}

/// The paths a test's child process was started with.
fn dirs_of(part: &serde_json::Value) -> [PathBuf; 2] {
    ["from", "new"].map(|name| PathBuf::from(part[name].as_str().unwrap()))
}

#[test]
fn a_create_killed_as_files_are_placed_is_put_back_or_finished_and_spares_the_sibling() {
    if let Some(part) = part() {
        let [from, new] = dirs_of(&part);
        let at = CommitId::parse(part["at"].as_str().unwrap()).unwrap();
        born(&from, &new, &at, &mut From::new(&from, &linked));
        return;
    }
    let test = "jj::placing_tests::\
                a_create_killed_as_files_are_placed_is_put_back_or_finished_and_spares_the_sibling";
    // The store is written once before, where a create would make its branch.
    let steps = STEPS.map(|(step, finished)| (format!("{step}#2"), finished));
    for (step, finished) in steps
        .into_iter()
        .chain([("store-files-placed".into(), false)])
    {
        let repo = pinned(&[], "f.* -text\n");
        let before = each_file(&repo.dir);
        let new = repo.dir.with_file_name("new");
        let at = repo.two.as_str();
        let part = serde_json::json!({"from": repo.dir, "new": new, "at": at});

        killed_at(&step, test, &part);
        let none_yet = ["store-checked#2", "store-noted#2"].contains(&step.as_str());
        assert_eq!(on_disk(&new).is_empty(), none_yet, "{step}");
        drop(Session::open(&repo.dir).unwrap());

        assert!(!note_of(&repo).exists(), "{step}");
        let mut after = each_file(&repo.dir);
        if finished {
            for (_, names, ..) in &mut after {
                assert_eq!(*names, 2, "{step}");
                *names = 1;
            }
            // As after any write a later command finished, jj reads its files once more.
            drop(Session::open(&new).unwrap());
            assert_settled(&new, &step);
        }
        assert_eq!(after, before, "{step}");
        assert_eq!(on_disk(&new).len(), if finished { 5 } else { 0 }, "{step}");
    }
}

#[test]
fn a_share_killed_part_way_leaves_every_file_as_recorded_and_can_be_made_again() {
    let changed = ["f.crlf", "f.lfs", "f.txt", "f.u16"];
    if let Some(part) = part() {
        let [from, new] = dirs_of(&part);
        place(&new, &changed, &mut From::new(&from, &linked));
        return;
    }
    let test = "jj::placing_tests::\
                a_share_killed_part_way_leaves_every_file_as_recorded_and_can_be_made_again";
    for step in [
        "repair-file-converted",
        "repair-file-replaced",
        "repair-file-replaced#3",
        "repair-index-told",
    ] {
        let repo = pinned(&[], "f.* -text\n");
        let new = repo.dir.with_file_name("new");
        born(
            &repo.dir,
            &new,
            &repo.one,
            &mut From::new(&repo.dir, &copied),
        );
        detach(&new, &repo.two);
        let content = |dir: &Path| each_file(dir).into_iter().map(|file| file.3);
        let before: Vec<_> = content(&repo.dir).collect();
        let part = serde_json::json!({"from": repo.dir, "new": new});

        killed_at(step, test, &part);
        assert!(note_of(&repo).exists(), "{step}");
        drop(Session::open(&new).unwrap());

        assert!(!note_of(&repo).exists(), "{step}");
        for dir in [&repo.dir, &new] {
            assert!(content(dir).eq(before.iter().cloned()), "{step}");
        }
        assert_eq!(git(&new, &["status", "--porcelain"]), "", "{step}");
        let placed = place(&new, &changed, &mut From::new(&repo.dir, &linked));
        assert_eq!((placed.kept.len(), placed.written), (4, 0), "{step}");
        assert!(!new.join(".jj/rwv-placed").exists(), "{step}");
        assert_settled(&new, step);
    }
}

#[test]
fn an_edit_saved_as_a_checkouts_files_are_shared_is_not_written_over() {
    let repo = pinned(&[], "f.* -text\n");
    let new = repo.dir.with_file_name("new");
    born(
        &repo.dir,
        &new,
        &repo.two,
        &mut From::new(&repo.dir, &copied),
    );
    let edited = new.join("f.txt");
    let saves = edited.clone();
    meanwhile("repair-file-converted", move || {
        std::fs::write(saves, "mine\n").unwrap();
        Ok(())
    });

    let placed = place(
        &new,
        &["f.crlf", "f.txt"],
        &mut From::new(&repo.dir, &linked),
    );

    assert_eq!(
        (placed.kept, placed.written),
        (vec!["f.crlf".to_owned()], 1)
    );
    assert_eq!(std::fs::read(&edited).unwrap(), b"mine\n");
    assert_eq!(git(&new, &["status", "--porcelain"]), " M f.txt");
    let sibling = std::fs::read(repo.dir.join("f.txt")).unwrap();
    assert_eq!(sibling, b"first\ntwo\n");
}

#[test]
fn an_edit_moved_along_is_never_shared_and_reaches_no_sibling() {
    let text = |first: &str, last: &str| format!("{first}\n2\n3\n4\n5\n6\n7\n8\n{last}\n");
    for in_conflict in [false, true] {
        let repo = pinned(&[], "* -text\n");
        put(&repo.dir, "f.txt", text("1", "9").as_bytes());
        put(&repo.dir, "other", b"old\n");
        let from = commit_all(&repo.dir, "from");
        let [new, moved] = ["new", "moved"].map(|name| repo.dir.with_file_name(name));
        born(&repo.dir, &new, &from, &mut From::new(&repo.dir, &linked));
        git(&new, &["switch", "-q", "-c", "topic"]);
        git(
            &repo.dir,
            &["worktree", "add", "-q", "--detach", moved.to_str().unwrap()],
        );
        put(&moved, "f.txt", text("in", "9").as_bytes());
        put(&moved, "other", b"new\n");
        let to = commit_all(&moved, "to");
        // As an editor that saves by a rename does.
        std::fs::remove_file(new.join("f.txt")).unwrap();
        let mine = if in_conflict {
            text("mine", "9")
        } else {
            text("1", "mine")
        };
        put(&new, "f.txt", mine.as_bytes());
        let held = |dir: &Path| {
            ["f.txt", "other"].map(|name| {
                let at = dir.join(name);
                (at.metadata().unwrap().ino(), std::fs::read(at).unwrap())
            })
        };
        let before = [&repo.dir, &moved].map(|dir| held(dir));
        assert_eq!(held(&new)[1], before[0][1], "other is shared");

        let topic = crate::vcs::RawRefName::new("topic");
        let along = Moved {
            branch: &topic,
            from: &from,
            to: &to,
            copies: &[],
        };
        let unresolved = Session::open(&new).unwrap().move_along(along).unwrap();
        let after = std::fs::read_to_string(new.join("f.txt")).unwrap();
        let changed = ["f.txt", "other"];
        let placed = place(&new, &changed, &mut From::new(&moved, &linked));

        assert_eq!(!unresolved.is_empty(), in_conflict);
        assert!(after.contains("mine") && after.contains("in\n"), "{after}");
        assert_eq!(placed.kept, ["other"], "in conflict: {in_conflict}");
        assert_eq!(held(&new)[0].1, after.as_bytes(), "{in_conflict}");
        assert_eq!(held(&new)[1], before[1][1], "other is shared again");
        assert_eq!([&repo.dir, &moved].map(|dir| held(dir)), before);
    }
}
