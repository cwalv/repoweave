//! `rwv status`, `rwv land` and `rwv abort` over files git converts between
//! its store and a checkout: through a filter as Git LFS has one, run once a
//! file or as one long-running process, `eol=crlf` and
//! `working-tree-encoding=UTF-16`. After each verb the files are byte for byte
//! what git itself writes there, and `git status` finds them clean, also when
//! it has to read them.

use crate::common;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::OnceLock;

const LIB: &str = "github/acme/lib";
const PROJECT: &str = "app";

const ATTRIBUTES: &str = "*.lfs filter=small -text\n*.proc filter=long -text\n\
                          *.crlf text eol=crlf\n*.u16 text working-tree-encoding=UTF-16\n";

/// Git LFS in small: `clean` keeps the content aside and gives a pointer to
/// it, `smudge` gives the content back, and each passes on what is neither.
const LFS: &str = r#"
import hashlib, os, sys
kept = os.path.join(os.path.dirname(os.path.abspath(__file__)), "kept")
def clean(b):
    if b.startswith(b"pointer "): return b
    name = hashlib.sha1(b).hexdigest()
    with open(os.path.join(kept, name), "wb") as f: f.write(b)
    return b"pointer " + name.encode() + b"\n"
def smudge(b):
    if not b.startswith(b"pointer "): return b
    with open(os.path.join(kept, b.split()[1].decode()), "rb") as f: return f.read()
does = {"clean": clean, "smudge": smudge}
i, o = sys.stdin.buffer, sys.stdout.buffer
def packets():
    found = []
    while True:
        size = i.read(4)
        if not size: sys.exit(0)
        if size == b"0000": return found
        found.append(i.read(int(size, 16) - 4))
def say(*lines):
    for line in lines: o.write(b"%04x" % (len(line) + 4) + line)
    o.write(b"0000"); o.flush()
if sys.argv[1] != "process":
    o.write(does[sys.argv[1]](i.read())); sys.exit(0)
packets(); say(b"git-filter-server\n", b"version=2\n")
packets(); say(b"capability=clean\n", b"capability=smudge\n")
while True:
    how = dict(l.decode().strip().split("=", 1) for l in packets())["command"]
    done = does[how](b"".join(packets()))
    say(b"status=success\n")
    say(*[done[n:n + 60000] for n in range(0, len(done), 60000)])
    say()
"#;

struct Weave {
    tmp: tempfile::TempDir,
    primary_lib: PathBuf,
    primary_project: PathBuf,
    ww: PathBuf,
    ww_lib: PathBuf,
}

/// Whether git writes a file of `UTF-16`, which names no byte order, big-endian:
/// its iconv chooses, and not the same everywhere.
fn is_big_endian() -> bool {
    static BIG_ENDIAN: OnceLock<bool> = OnceLock::new();
    *BIG_ENDIAN.get_or_init(|| {
        let tmp = common::tempdir().unwrap();
        init(tmp.path());
        std::fs::write(tmp.path().join(".gitattributes"), ATTRIBUTES).unwrap();
        std::fs::write(tmp.path().join("plain"), "a").unwrap();
        let blob = common::git_in(tmp.path(), &["hash-object", "-w", "plain"]);
        let entry = format!("100644,{blob},a.u16");
        common::git_in(
            tmp.path(),
            &["update-index", "--add", "--cacheinfo", &entry],
        );
        common::git_in(tmp.path(), &["checkout-index", "a.u16"]);
        let written = std::fs::read(tmp.path().join("a.u16")).unwrap();
        assert!(matches!(written[..2], [0xFE, 0xFF] | [0xFF, 0xFE]));
        written[0] == 0xFE
    })
}

fn files(text: &str) -> Vec<(&'static str, Vec<u8>)> {
    let wide = format!("\u{feff}h\u{e9} \u{d8}\n{text}\nlast\n");
    let order = match is_big_endian() {
        true => u16::to_be_bytes,
        false => u16::to_le_bytes,
    };
    vec![
        ("f.lfs", format!("large\n{text}\nlast\n").into_bytes()),
        ("f.proc", format!("larger\n{text}\nlast\n").into_bytes()),
        ("f.crlf", format!("one\r\n{text}\r\nlast\r\n").into_bytes()),
        ("f.u16", wide.encode_utf16().flat_map(order).collect()),
        ("f.txt", format!("one\n{text}\nlast\n").into_bytes()),
    ]
}

fn write(repo: &Path, text: &str) {
    for (name, bytes) in files(text) {
        std::fs::write(repo.join(name), bytes).unwrap();
    }
}

fn commit(repo: &Path, text: &str) -> String {
    write(repo, text);
    common::git_in(repo, &["add", "-A"]);
    common::git_in(repo, &["commit", "-q", "-m", text]);
    common::git_in(repo, &["rev-parse", "HEAD"])
}

fn init(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    common::git_in(path, &["init", "-q", "-b", "main"]);
    common::git_in(path, &["config", "user.email", "test@test.com"]);
    common::git_in(path, &["config", "user.name", "Test"]);
    common::git_in(path, &["config", "core.autocrlf", "false"]);
}

/// A primary and a workweave whose `lib` hold `start` in every file, the
/// workweave's with `feature` committed over it; `None` without python3.
fn weave() -> Option<Weave> {
    if common::skip_without_tool("python3") {
        return None;
    }
    let tmp = common::tempdir().unwrap();
    let filter = tmp.path().join("filter");
    std::fs::create_dir_all(filter.join("kept")).unwrap();
    std::fs::write(filter.join("lfs.py"), LFS).unwrap();

    let primary = tmp.path().join("primary");
    let primary_lib = common::under(&primary, LIB);
    init(&primary_lib);
    let run = |how: &str| format!("python3 '{}' {how}", filter.join("lfs.py").display());
    for (key, value) in [
        ("filter.small.clean", run("clean")),
        ("filter.small.smudge", run("smudge")),
        ("filter.small.required", "true".to_owned()),
        ("filter.long.process", run("process")),
        ("filter.long.required", "true".to_owned()),
    ] {
        common::git_in(&primary_lib, &["config", key, &value]);
    }
    std::fs::write(primary_lib.join(".gitattributes"), ATTRIBUTES).unwrap();
    let start = commit(&primary_lib, "start");

    let primary_project = primary.join("projects").join(PROJECT);
    init(&primary_project);
    common::set_up_lock_driver(&primary_project);
    let url = common::file_url(&primary_lib);
    let manifest = format!(
        "history = \"linear\"\n[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \"{url}\"\n\
         branch = \"main\"\nrole = \"owned\"\n"
    );
    std::fs::write(primary_project.join("rwv.toml"), manifest).unwrap();
    common::fixture_lock(&primary_project, &[(LIB, &url, &start)]);
    common::git_in(&primary_project, &["add", "-A"]);
    common::git_in(&primary_project, &["commit", "-q", "-m", "lock: initial"]);
    common::record_trunk(&primary_project);
    std::fs::write(primary.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();

    let ww = tmp.path().join("ww");
    let ww_lib = common::under(&ww, LIB);
    let ww_project = ww.join("projects").join(PROJECT);
    for (from, to) in [(&primary_lib, &ww_lib), (&primary_project, &ww_project)] {
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        let to = to.to_str().unwrap();
        common::git_in(from, &["worktree", "add", "-q", to, "-b", "ww/project"]);
    }
    common::record_feature(&primary_project, "ww/project", "main");
    std::fs::write(ww.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
    commit(&ww_lib, "feature");
    Some(Weave {
        tmp,
        primary_lib,
        primary_project,
        ww,
        ww_lib,
    })
}

impl Weave {
    /// Commit `text` in the primary, over what the workweave started from.
    fn move_the_target(&self, text: &str) {
        let tip = commit(&self.primary_lib, text);
        let url = common::file_url(&self.primary_lib);
        common::fixture_lock(&self.primary_project, &[(LIB, &url, &tip)]);
        common::git_in(
            &self.primary_project,
            &["commit", "-q", "-am", "lock: moved"],
        );
    }

    fn rwv(&self, args: &[&str]) -> Output {
        common::cli::run(args, &self.ww)
    }

    fn assert_no_edit_in_status(&self) {
        let out = common::cli::succeed(&["status", "--json"], &self.ww);
        let status = String::from_utf8_lossy(&out.stdout).into_owned();
        for (name, _) in files("") {
            assert!(!status.contains(name), "{status}");
        }
    }

    /// `repo` holds `text` as git writes it, and is clean, read or unread.
    fn assert_holds(&self, repo: &Path, text: &str) {
        let git_status = || common::git_in(repo, &["status", "--porcelain"]);
        assert_eq!(git_status(), "");
        let by_git = self.tmp.path().join("by-git");
        let prefix = format!("--prefix={}/", by_git.display());
        common::git_in(repo, &["checkout-index", "-a", "-f", &prefix]);
        for (name, bytes) in files(text) {
            let show = |bytes: &[u8]| bytes.escape_ascii().to_string();
            let stands = show(&std::fs::read(repo.join(name)).unwrap());
            assert_eq!(stands, show(&std::fs::read(by_git.join(name)).unwrap()));
            if name != "f.u16" {
                assert_eq!(stands, show(&bytes));
            }
        }
        self.assert_no_edit_in_status();
        for (name, _) in files("") {
            let bytes = std::fs::read(repo.join(name)).unwrap();
            std::fs::write(repo.join(name), bytes).unwrap();
        }
        self.assert_no_edit_in_status();
        assert_eq!(git_status(), "");
    }
}

#[test]
fn a_landing_writes_each_converted_file_as_git_does() {
    let Some(w) = weave() else { return };
    w.assert_holds(&w.ww_lib, "feature");

    common::cli::succeed(&["land"], &w.ww);

    w.assert_holds(&w.primary_lib, "feature");
    w.assert_holds(&w.ww_lib, "feature");
}

/// Stops a landing on a conflict in every file, and checks that it shows each
/// in the file's own form.
fn stopped_on_a_conflict(w: &Weave) {
    w.move_the_target("target");
    let out = w.rwv(&["land"]);
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    let mut unmerged = common::git_in(&w.ww_lib, &["diff", "--name-only", "--diff-filter=U"])
        .lines()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    unmerged.sort();
    assert_eq!(unmerged, ["f.crlf", "f.lfs", "f.proc", "f.txt", "f.u16"]);
    let read = |name: &str| std::fs::read(w.ww_lib.join(name)).unwrap();
    let crlf = String::from_utf8(read("f.crlf")).unwrap();
    assert!(crlf.contains("\r\n<<<<<<< "), "{crlf:?}");
    assert!(!crlf.replace("\r\n", "").contains('\n'), "{crlf:?}");
    let order = match is_big_endian() {
        true => u16::from_be_bytes,
        false => u16::from_le_bytes,
    };
    let wide: Vec<u16> = read("f.u16")
        .as_chunks::<2>()
        .0
        .iter()
        .map(|unit| order(*unit))
        .collect();
    let wide = String::from_utf16(&wide).unwrap();
    assert!(wide.contains("\n<<<<<<< "), "{wide:?}");
    for pointers in ["f.lfs", "f.proc"] {
        let shown = String::from_utf8(read(pointers)).unwrap();
        assert!(shown.starts_with("<<<<<<< "), "{shown:?}");
        assert!(shown.contains("\npointer "), "{shown:?}");
    }
}

#[test]
fn a_conflict_in_converted_files_is_resolved_and_landed() {
    let Some(w) = weave() else { return };
    stopped_on_a_conflict(&w);
    common::cli::succeed(&["status"], &w.ww);

    write(&w.ww_lib, "resolved");
    common::git_in(&w.ww_lib, &["add", "-A"]);
    common::cli::succeed(&["land", "--continue"], &w.ww);

    w.assert_holds(&w.ww_lib, "resolved");
    w.assert_holds(&w.primary_lib, "resolved");
}

#[test]
fn an_abort_puts_converted_files_back_as_git_writes_them() {
    let Some(w) = weave() else { return };
    stopped_on_a_conflict(&w);

    common::cli::succeed(&["abort"], &w.ww);

    w.assert_holds(&w.ww_lib, "feature");
    w.assert_holds(&w.primary_lib, "target");
}
