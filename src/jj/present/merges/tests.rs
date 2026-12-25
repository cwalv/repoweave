use super::*;
use crate::git::git_command_in_test;
use crate::jj::present::blobs;
use crate::manifest::LockFile;
use crate::vcs::Why;
use jj_lib::files::FileMergeHunkLevel;
use std::path::Path;

/// Every set of these files a tree can hold: a file, one beside its
/// directory's place, and directories one and two deep.
fn trees() -> Vec<Vec<&'static str>> {
    let paths = ["a", "d", "d/x", "d/y", "d/e/z", "e/x"];
    let sets = (0..1 << paths.len()).map(|set: usize| {
        let held = paths.iter().enumerate();
        held.filter(|(n, _)| set & (1 << n) != 0)
            .map(|(_, path)| *path)
            .collect::<Vec<_>>()
    });
    sets.filter(|held| !(held.contains(&"d") && held.iter().any(|path| path.starts_with("d/"))))
        .collect()
}

#[test]
fn what_the_sides_changed_never_hides_a_rename_the_whole_trees_show() {
    let tmp = crate::tempdir().unwrap();
    let git = gix::init_bare(tmp.path()).unwrap();
    let trees: Vec<_> = trees()
        .into_iter()
        .map(|held| {
            let file = |path: &str| {
                let id = git.write_blob(path).unwrap().detach();
                (path.to_owned(), (Mode::FILE, id))
            };
            let entries: index::Entries = held.into_iter().map(file).collect();
            let id = index::write_tree(&git, &entries).unwrap();
            (entries, id)
        })
        .collect();
    let (mut met, mut passed_over) = (0, 0);
    for (was, base) in &trees {
        let sides: Vec<_> = trees
            .iter()
            .map(|(held, id)| (held, blobs::changes(&git, Some(*base), *id).unwrap()))
            .collect();
        for (our, by_us) in &sides {
            for (their, by_them) in &sides {
                let asked = may_have_moved(by_us, by_them);
                let meets = may_meet_a_rename([was, our, their]);
                let names = [was, our, their].map(|held| held.keys().collect::<Vec<_>>());
                assert!(asked || !meets, "{names:?}");
                met += usize::from(meets);
                passed_over += usize::from(!asked);
            }
        }
    }
    assert!(met > 0 && passed_over > 0, "{met} {passed_over}");
}

#[test]
fn a_driver_is_run_by_its_program_everywhere_but_on_windows() {
    let by = |on_windows| [RWV_MERGE_DRIVER_NAME, "mine"].map(|name| merged_by(name, on_windows));
    assert_eq!(by(false), [MergedBy::ItsProgram, MergedBy::ItsProgram]);
    assert_eq!(by(true), [MergedBy::ThisProcess, MergedBy::Nothing]);
}

/// A repository whose config defines each of `drivers`, and whose
/// `info/attributes` is `attributes`.
fn repo_with(
    drivers: &[(&str, &str)],
    attributes: &str,
) -> (tempfile::TempDir, gix::Repository, std::path::PathBuf) {
    let dir = crate::tempdir().unwrap();
    gix::init(dir.path()).unwrap();
    for (name, command) in drivers {
        let out = git_command_in_test()
            .args(["config", &format!("merge.{name}.driver"), command])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success());
    }
    let info = dir.path().join(".git").join("info");
    std::fs::create_dir_all(&info).unwrap();
    std::fs::write(info.join("attributes"), attributes).unwrap();
    let git = gix::open(dir.path()).unwrap();
    (dir, git, info.join("attributes"))
}

fn merger_on_windows(git: &gix::Repository) -> Merger<'_> {
    let texts = MergeOptions {
        hunk_level: FileMergeHunkLevel::Line,
        same_change: jj_lib::merge::SameChange::Accept,
    };
    let none = gix::ObjectId::empty_tree(git.object_hash());
    let mut merger = Merger::by_attributes_in(git, none, &texts).unwrap();
    merger.on_windows = true;
    merger
}

fn stages(git: &gix::Repository, texts: [&str; 3]) -> Stages {
    texts.map(|text| Some((Mode::FILE, git.write_blob(text).unwrap().detach())))
}

const LINES: [&str; 3] = ["1\n2\n3\n", "one\n2\n3\n", "1\n2\nthree\n"];

#[test]
fn a_merge_that_needs_a_driver_on_windows_refuses_and_names_it_and_the_way_out() {
    let drivers = [("mine", "echo ran > ran"), ("idle", "echo ran > ran")];
    let named = "a merge=mine\nb/c merge=mine\nd merge=idle\ne merge=nobody\nu merge=union\n";
    let (dir, git, attributes) = repo_with(&drivers, named);
    let [base, ours, _] = LINES;
    let merge = || {
        let mut merger = merger_on_windows(&git);
        for path in ["a", "b/c", "e", "u"] {
            merger.file(path, stages(&git, LINES)).unwrap();
        }
        let one_side = merger.file("d", stages(&git, [base, ours, base])).unwrap();
        assert!(one_side.is_none(), "one side alone changed it");
        merger.said()
    };
    let refused = merge().unwrap_err();
    let VcsError::Refused { refusal, .. } = &refused else {
        panic!("{refused:?}")
    };
    let Why::MergeDriver(said) = &refusal.why else {
        panic!("{refused:?}")
    };
    assert!(said.contains(": mine (for a, b/c). "), "{said}");
    assert!(!said.contains("idle"), "{said}");
    let (_, printed) = said
        .rsplit_once("add the line `<path> !merge` to ")
        .unwrap();
    let resolve = |path: &Path| crate::path_spelling::resolve(path).unwrap();
    assert_eq!(resolve(Path::new(printed)), resolve(&attributes));
    assert_eq!(
        crate::refusal::kind_of(&refused.into()),
        Some(crate::refusal::RefusalKind::MergeDriverNotRun)
    );

    let taken_out = format!("{named}a !merge\nb/c !merge\n");
    std::fs::write(attributes, taken_out).unwrap();
    assert_eq!(merge().unwrap(), "");
    assert!(!dir.path().join("ran").exists(), "a driver was run");
}

fn lock_of(members: &[(&str, char)]) -> String {
    let entry = |(name, pin): &(&str, char)| {
        let pin = pin.to_string().repeat(40);
        let url = format!("https://x.org/{name}.git");
        let entry = serde_json::json!({ "type": "git", "url": url, "version": pin });
        (format!("github/x/{name}"), entry)
    };
    let entries: serde_json::Map<_, _> = members.iter().map(entry).collect();
    serde_json::json!({ "repositories": entries }).to_string()
}

#[test]
fn a_lock_merges_on_windows_as_its_driver_merges_it_and_the_driver_is_not_run() {
    let lock = LockFile::FILE_NAME;
    let named = format!("{lock} merge={RWV_MERGE_DRIVER_NAME}\n");
    let (dir, git, _) = repo_with(&[(RWV_MERGE_DRIVER_NAME, "echo ran > ran")], &named);
    let base = lock_of(&[("app", '1')]);
    let docs_added = lock_of(&[("app", '1'), ("docs", '1')]);
    let app_moved = lock_of(&[("app", '2')]);
    let app_moved_too = lock_of(&[("app", '3')]);
    for (texts, settles) in [
        ([&base, &docs_added, &app_moved], true),
        ([&base, &app_moved, &app_moved_too], false),
    ] {
        let mut merger = merger_on_windows(&git);
        let made = merger.file(lock, stages(&git, texts.map(String::as_str)));
        let ((_, id), clean) = match made.unwrap().unwrap() {
            Merged::Clean(file) => (file, true),
            Merged::Stopped(left) => (left.file.unwrap(), false),
        };
        assert_eq!(clean, settles);
        assert_eq!(merger.said().unwrap().is_empty(), settles);
        assert!(!dir.path().join("ran").exists(), "the driver was run");

        let given = crate::tempdir().unwrap();
        let files = ["base", "yours", "incoming"].map(|name| given.path().join(name));
        for (file, text) in files.iter().zip(texts) {
            std::fs::write(file, text).unwrap();
        }
        let ended = lock_driver::run(&files[0], &files[1], &files[2], dir.path()).unwrap();
        assert_eq!(ended == DriverOutcome::Merged, settles);
        let by_driver = std::fs::read_to_string(&files[1]).unwrap();
        let ours = String::from_utf8(index::text(&git, id).unwrap()).unwrap();
        assert_eq!(ours, by_driver);
    }
}
