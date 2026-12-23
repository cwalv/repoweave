use super::engine::Session;
use super::moved_elsewhere_tests::{git, write};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn committed(at: &Path, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::fs::canonicalize(at).unwrap().join("home");
    std::fs::create_dir(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    for (file, text) in files {
        write(&dir, file, text);
    }
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "base"]);
    dir
}

fn everything_under(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => {
                found.extend(everything_under(&path));
                found.insert(path, Vec::new());
            }
            false => {
                let bytes = std::fs::read(&path).unwrap();
                found.insert(path, bytes);
            }
        }
    }
    found
}

/// Open `checkout`, which refuses with nothing under `root` written.
fn refused(root: &Path, checkout: &Path) -> String {
    let before = everything_under(root);
    let said = match Session::open(checkout) {
        Ok(_) => panic!("the checkout opened"),
        Err(e) => e.to_string(),
    };
    assert!(before == everything_under(root), "it wrote: {said}");
    said
}

#[test]
fn a_file_a_filter_converts_refuses_the_primary_and_a_linked_checkout() {
    let tmp = crate::tempdir().unwrap();
    let files = [(".gitattributes", "*.bin filter=lfs -text\n"), ("a", "a\n")];
    let home = committed(tmp.path(), &files);
    git(&home, &["config", "filter.lfs.clean", "echo pointer"]);
    git(&home, &["config", "filter.lfs.smudge", "echo content"]);
    write(&home, "big.bin", "content\n");
    git(&home, &["add", "."]);
    git(&home, &["commit", "-q", "-m", "big"]);
    assert_eq!(git(&home, &["show", "HEAD:big.bin"]), "pointer");
    let side = home.with_file_name("side");
    git(&home, &["worktree", "add", "-q", side.to_str().unwrap()]);

    for checkout in [&home, &side] {
        let said = refused(tmp.path(), checkout);
        assert_eq!(
            said,
            format!(
                "open {} on the jj engine: big.bin has the attribute filter=lfs, \
                 which jj does not apply; the git engine handles it",
                checkout.display()
            )
        );
        assert!(!checkout.join(".jj").exists());
    }
}

#[test]
fn a_filter_named_only_by_an_edit_not_yet_staged_refuses_as_git_add_would_run_it() {
    let tmp = crate::tempdir().unwrap();
    let home = committed(tmp.path(), &[(".gitattributes", "\n"), ("a", "a\n")]);
    drop(Session::open(&home).unwrap());
    write(&home, ".gitattributes", "a filter=lfs\n");
    let said = refused(tmp.path(), &home);
    assert!(said.contains("a has the attribute filter=lfs"), "{said}");
}

#[test]
fn an_attribute_that_changes_the_bytes_stored_refuses_naming_it() {
    for set in [
        "text eol=crlf",
        "working-tree-encoding=UTF-16LE-BOM",
        "ident",
    ] {
        let tmp = crate::tempdir().unwrap();
        let attributes = format!("*.txt {set}\n");
        let home = committed(
            tmp.path(),
            &[("a.txt", ""), (".gitattributes", &attributes)],
        );
        let said = refused(tmp.path(), &home);
        let named = set.rsplit(' ').next().unwrap();
        let expected = format!("a.txt has the attribute {named},");
        assert!(said.contains(&expected), "{said}");
    }
}

#[test]
fn core_autocrlf_refuses_naming_it_and_a_file() {
    for config in ["autocrlf = true", "autocrlf = input", "autocrlf"] {
        let tmp = crate::tempdir().unwrap();
        let home = committed(tmp.path(), &[("a", "a\n")]);
        let at = home.join(".git").join("config");
        let before = std::fs::read_to_string(&at).unwrap();
        std::fs::write(&at, format!("{before}[core]\n\t{config}\n")).unwrap();
        let said = refused(tmp.path(), &home);
        let expected = "core.autocrlf is set, and jj would not convert a as git does";
        assert!(said.contains(expected), "{said}");
        assert!(!home.join(".jj").exists());

        std::fs::write(&at, before).unwrap();
        drop(Session::open(&home).unwrap());
    }
}

#[test]
fn a_repository_with_the_ordinary_attributes_opens() {
    let tmp = crate::tempdir().unwrap();
    let attributes = "* text=auto\n*.sh text eol=lf\n*.png binary\n*.md text diff=markdown\n\
                      *.lock merge=ours -diff\n*.c -filter -ident\nunused filter=lfs\n";
    let files = [
        (".gitattributes", attributes),
        ("run.sh", "true\n"),
        ("a.png", "png\n"),
        ("a.md", "text\n"),
        ("a.lock", "lock\n"),
        ("a.c", "int a;\n"),
    ];
    let home = committed(tmp.path(), &files);
    drop(Session::open(&home).unwrap());
    assert_eq!(git(&home, &["status", "--porcelain"]), "");
}
