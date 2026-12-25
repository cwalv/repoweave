//! What a checkout holds, as the build's engine reads it under each setting of
//! git's that could change it, beside what the installed git reads.

use crate::git::git_command_in_test;
use crate::path_spelling::wire_path;
use crate::vcs::EditKind;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = git_command_in_test()
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn put(dir: &Path, path: &str, text: &str) {
    let at = dir.join(path);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, text).unwrap();
}

/// A checkout linked to `clone`, with an edited, a staged, an untracked and an
/// ignored file.
struct Seat {
    _root: tempfile::TempDir,
    root: PathBuf,
    clone: PathBuf,
    dir: PathBuf,
}

const TRACKED: [&str; 6] = [
    "edited", "staged", "about", "crlf.txt", "far/away", "near/by",
];

impl Seat {
    fn new() -> Self {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let (clone, dir) = (root.join("clone"), root.join("seat"));
        std::fs::create_dir(&clone).unwrap();
        git(&clone, &["init", "-q", "-b", "main"]);
        for path in TRACKED {
            put(&clone, path, &format!("{path} one\n{path} two\n"));
        }
        put(&clone, ".gitignore", "*.log\n");
        #[cfg(unix)]
        std::os::unix::fs::symlink("about", clone.join("link")).unwrap();
        git(&clone, &["add", "."]);
        git(&clone, &["commit", "-qm", "base"]);
        let to = dir.to_str().unwrap();
        git(&clone, &["worktree", "add", "-q", "-b", "seat", to]);
        Self {
            _root: tmp,
            root,
            clone,
            dir,
        }
    }

    fn with_module() -> Self {
        let s = Self::new();
        let module = s.root.join("module");
        std::fs::create_dir(&module).unwrap();
        git(&module, &["init", "-q", "-b", "main"]);
        put(&module, "inner", "inner\n");
        git(&module, &["add", "."]);
        git(&module, &["commit", "-qm", "module"]);
        let from = module.to_str().unwrap();
        git(&s.dir, &["submodule", "--quiet", "add", from, "mod"]);
        git(&s.dir, &["commit", "-qm", "module"]);
        s
    }

    fn set(&self, key: &str, value: &str) {
        git(&self.dir, &["config", key, value]);
    }

    fn work(&self) {
        put(&self.dir, "edited", "edited by hand\n");
        put(&self.dir, "staged", "staged by hand\n");
        let stage = ["-c", "core.safecrlf=false", "update-index", "staged"];
        git(&self.dir, &stage);
        put(&self.dir, "new", "mine\n");
        put(&self.dir, "below/new", "mine\n");
        put(&self.dir, "a.log", "mine\n");
    }

    fn status(&self, args: &[&str]) -> Vec<String> {
        let text = git(
            &self.dir,
            &[&["status", "--porcelain", "-z"], args].concat(),
        );
        let mut fields = text.split('\0').filter(|field| !field.is_empty());
        let mut found = Vec::new();
        while let Some(record) = fields.next() {
            found.push(record.to_owned());
            if record[..2].contains(['R', 'C']) {
                found.push(format!("from {}", fields.next().unwrap()));
            }
        }
        found
    }
}

type Row = (&'static str, fn(&Seat));

fn module(s: &Seat) -> PathBuf {
    s.dir.join("mod")
}

fn old(path: &Path) {
    let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(at).unwrap();
}

fn same_stat(s: &Seat) {
    let about = s.dir.join("about");
    old(&about);
    git(&s.dir, &["status"]);
    git(&s.dir, &["update-index", "--refresh"]);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::write(&about, "about TWO\nabout one\n").unwrap();
    old(&about);
}

fn module_new(s: &Seat) {
    put(&module(s), "new", "mine\n");
}
fn module_edit(s: &Seat) {
    put(&module(s), "inner", "mine\n");
}
fn module_moved(s: &Seat) {
    put(&module(s), "inner", "mine\n");
    git(&module(s), &["commit", "-qam", "mine"]);
}
fn in_gitmodules(s: &Seat, how: &str) {
    git(
        &s.dir,
        &["config", "-f", ".gitmodules", "submodule.mod.ignore", how],
    );
    git(&s.dir, &["commit", "-qam", "ignore"]);
}
fn crlf(s: &Seat) {
    put(&s.dir, "crlf.txt", "crlf.txt one\r\ncrlf.txt two\r\n");
}
fn mixed(s: &Seat) {
    put(
        &s.dir,
        "crlf.txt",
        "crlf.txt one\r\ncrlf.txt two\nthree\r\n",
    );
}
#[cfg(unix)]
fn hook(s: &Seat, says: &str) {
    let at = s.root.join("fsmonitor");
    crate::write_executable(&at, format!("#!/bin/sh\nprintf '{says}'\n"));
    s.set("core.fsmonitor", at.to_str().unwrap());
    git(&s.dir, &["update-index", "--fsmonitor"]);
    git(&s.dir, &["status"]);
}
fn sparse(s: &Seat, how: &str, rules: &[&str]) {
    git(&s.dir, &[&["sparse-checkout", "set", how], rules].concat());
    put(&s.dir, "far/away", "mine\n");
}
/// `about` as only a filter tells it from what is staged: its size is the same.
fn shouted(s: &Seat) {
    attributes(s);
    put(&s.dir, "about", "ABOUT one\nabout two\n");
}
fn attributes(s: &Seat) {
    s.set("filter.up.clean", "tr A-Z a-z");
    s.set("filter.up.smudge", "cat");
}

const PLAIN: &[Row] = &[
    ("nothing set", |_| {}),
    ("status.showUntrackedFiles=no", |s| {
        s.set("status.showUntrackedFiles", "no")
    }),
    ("status.showUntrackedFiles=normal", |s| {
        s.set("status.showUntrackedFiles", "normal")
    }),
    ("status.showUntrackedFiles=all", |s| {
        s.set("status.showUntrackedFiles", "all")
    }),
    #[cfg(unix)]
    ("core.fileMode=false", |s| {
        s.set("core.fileMode", "false");
        chmod(&s.dir.join("about"));
    }),
    #[cfg(unix)]
    ("core.fileMode=true", |s| {
        s.set("core.fileMode", "true");
        chmod(&s.dir.join("about"));
    }),
    ("core.ignoreStat=true", |s| {
        s.set("core.ignoreStat", "true");
        std::fs::remove_file(s.dir.join("about")).unwrap();
        git(&s.dir, &["checkout", "--", "about"]);
        put(&s.dir, "about", "mine\n");
    }),
    ("same stat, defaults", same_stat),
    ("core.checkStat=minimal", |s| {
        s.set("core.checkStat", "minimal");
        same_stat(s);
    }),
    ("core.trustctime=false", |s| {
        s.set("core.trustctime", "false");
        same_stat(s);
    }),
    ("core.untrackedCache=true", |s| {
        s.set("core.untrackedCache", "true");
        git(&s.dir, &["update-index", "--force-untracked-cache"]);
        git(&s.dir, &["status"]);
        put(&s.dir, "near/new", "mine\n");
    }),
    #[cfg(unix)]
    ("core.fsmonitor=a hook, all may have changed", |s| {
        s.set("core.fsmonitorHookVersion", "2");
        hook(s, "t\\0/\\0");
        put(&s.dir, "about", "mine\n");
    }),
    #[cfg(unix)]
    ("core.fsmonitor=a hook, nothing changed", |s| {
        s.set("core.fsmonitorHookVersion", "2");
        hook(s, "t\\0");
        put(&s.dir, "about", "mine\n");
    }),
    ("core.splitIndex=true", |s| {
        s.set("core.splitIndex", "true");
        git(&s.dir, &["update-index", "--split-index"]);
        put(&s.dir, "about", "mine\n");
        git(&s.dir, &["add", "about"]);
    }),
    ("index.version=4", |s| {
        s.set("index.version", "4");
        git(&s.dir, &["update-index", "--index-version", "4"]);
    }),
    ("index.skipHash=true", |s| {
        s.set("index.skipHash", "true");
        git(&s.dir, &["update-index", "--force-write-index"]);
    }),
    ("feature.manyFiles=true", |s| {
        s.set("feature.manyFiles", "true");
        git(&s.dir, &["update-index", "--force-write-index"]);
        git(&s.dir, &["status"]);
        put(&s.dir, "near/new", "mine\n");
    }),
    ("core.autocrlf=true", |s| {
        s.set("core.autocrlf", "true");
        crlf(s);
    }),
    ("core.autocrlf=input", |s| {
        s.set("core.autocrlf", "input");
        crlf(s);
    }),
    ("core.autocrlf=true, safecrlf=true, mixed", |s| {
        s.set("core.autocrlf", "true");
        s.set("core.safecrlf", "true");
        mixed(s);
    }),
    ("core.autocrlf=input, safecrlf=true", |s| {
        s.set("core.autocrlf", "input");
        s.set("core.safecrlf", "true");
        crlf(s);
    }),
    ("core.eol=crlf, info/attributes text", |s| {
        s.set("core.eol", "crlf");
        put(&s.clone, ".git/info/attributes", "*.txt text\n");
        crlf(s);
    }),
    ("core.bigFileThreshold=1", |s| {
        s.set("core.bigFileThreshold", "1");
        put(&s.clone, ".git/info/attributes", "about filter=up\n");
        shouted(s);
    }),
    ("core.ignoreCase=true, another name", |s| {
        s.set("core.ignoreCase", "true");
        put(&s.dir, "ABOUT", "mine\n");
        put(&s.dir, "NEAR/new", "mine\n");
        put(&s.dir, "B.LOG", "mine\n");
    }),
    ("core.ignoreCase=false, another name", |s| {
        s.set("core.ignoreCase", "false");
        put(&s.dir, "ABOUT", "mine\n");
        put(&s.dir, "B.LOG", "mine\n");
    }),
    ("core.precomposeUnicode=true", |s| {
        s.set("core.precomposeUnicode", "true");
        composed(s);
    }),
    ("core.precomposeUnicode=false", |s| {
        s.set("core.precomposeUnicode", "false");
        composed(s);
    }),
    #[cfg(unix)]
    ("core.symlinks=false, a link stands", |s| {
        s.set("core.symlinks", "false")
    }),
    #[cfg(unix)]
    ("core.symlinks=false, a file for the link", |s| {
        s.set("core.symlinks", "false");
        std::fs::remove_file(s.dir.join("link")).unwrap();
        put(&s.dir, "link", "mine");
    }),
    ("core.excludesFile, absolute", |s| {
        put(&s.root, "mine", "new\n");
        s.set("core.excludesFile", s.root.join("mine").to_str().unwrap());
    }),
    ("core.excludesFile, relative", |s| {
        put(&s.dir, "near/by", "new\n");
        s.set("core.excludesFile", "near/by");
    }),
    ("core.excludesFile, none there", |s| {
        s.set("core.excludesFile", "/none/there")
    }),
    ("core.excludesFile, empty", |s| {
        s.set("core.excludesFile", "")
    }),
    (".git/info/exclude", |s| {
        put(&s.clone, ".git/info/exclude", "new\n")
    }),
    ("core.attributesFile, absolute", |s| {
        put(&s.root, "mine", "about filter=up\n");
        s.set("core.attributesFile", s.root.join("mine").to_str().unwrap());
        shouted(s);
    }),
    ("core.attributesFile, relative", |s| {
        put(&s.dir, "near/by", "about filter=up\n");
        s.set("core.attributesFile", "near/by");
        shouted(s);
    }),
    (".git/info/attributes, -text over autocrlf", |s| {
        s.set("core.autocrlf", "true");
        put(&s.clone, ".git/info/attributes", "*.txt -text\n");
        crlf(s);
    }),
    (".git/info/attributes, a filter", |s| {
        put(&s.clone, ".git/info/attributes", "about filter=up\n");
        shouted(s);
    }),
    ("attr.tree", |s| {
        put(&s.dir, ".gitattributes", "about filter=up\n");
        git(&s.dir, &["add", ".gitattributes"]);
        git(&s.dir, &["commit", "-qm", "attributes"]);
        s.set("attr.tree", "HEAD~1");
        shouted(s);
    }),
    ("sparse, cone", |s| sparse(s, "--cone", &["near"])),
    ("sparse, cone, index.sparse", |s| {
        sparse(s, "--cone", &["--sparse-index", "near"])
    }),
    ("sparse, no cone", |s| {
        sparse(s, "--no-cone", &["/*", "!/far/"])
    }),
    ("sparse, sparse.expectFilesOutsideOfPatterns=true", |s| {
        s.set("sparse.expectFilesOutsideOfPatterns", "true");
        sparse(s, "--cone", &["near"]);
    }),
    ("sparse, an untracked file outside", |s| {
        git(
            &s.dir,
            &["sparse-checkout", "set", "--cone", "--sparse-index", "near"],
        );
        put(&s.dir, "far/new", "mine\n");
    }),
    ("assume-unchanged", |s| {
        git(&s.dir, &["update-index", "--assume-unchanged", "about"]);
        put(&s.dir, "about", "mine\n");
    }),
    ("skip-worktree", |s| {
        git(&s.dir, &["update-index", "--skip-worktree", "about"]);
        put(&s.dir, "about", "mine\n");
    }),
    ("status.renames=copies", |s| {
        s.set("status.renames", "copies");
        git(&s.dir, &["mv", "about", "moved"]);
    }),
    ("status.renames=false", |s| {
        s.set("status.renames", "false");
        git(&s.dir, &["mv", "about", "moved"]);
    }),
    ("status.relativePaths, branch, showStash, short", |s| {
        for key in ["relativePaths", "branch", "showStash", "short"] {
            s.set(&format!("status.{key}"), "true");
        }
        s.set("status.submoduleSummary", "true");
        s.set("color.ui", "always");
        s.set("column.ui", "always");
    }),
    ("core.quotePath", |s| {
        s.set("core.quotePath", "true");
        put(&s.dir, "n\u{e9}w", "mine\n");
        put(&s.dir, "\u{e9}.log", "mine\n");
    }),
    ("extensions.worktreeConfig", |s| {
        s.set("extensions.worktreeConfig", "true");
        put(&s.root, "mine", "new\n");
        let mine = s.root.join("mine");
        let rules = [
            "config",
            "--worktree",
            "core.excludesFile",
            mine.to_str().unwrap(),
        ];
        git(&s.dir, &rules);
        git(
            &s.dir,
            &["config", "--worktree", "status.showUntrackedFiles", "no"],
        );
    }),
    ("include.path and includeIf", |s| {
        put(&s.root, "mine", "new\n");
        let rules = s.root.join("mine");
        put(
            &s.root,
            "more",
            &format!("[core]\nexcludesFile = {}\n", wire_path(&rules)),
        );
        let key = "includeIf.onbranch:seat.path";
        s.set(key, s.root.join("more").to_str().unwrap());
    }),
    ("attr.tree, attributes there alone", |s| {
        put(&s.dir, ".gitattributes", "about filter=up\n");
        git(&s.dir, &["add", ".gitattributes"]);
        git(&s.dir, &["commit", "-qm", "attributes"]);
        git(&s.dir, &["rm", "-q", ".gitattributes"]);
        git(&s.dir, &["commit", "-qm", "none"]);
        s.set("attr.tree", "HEAD~1");
        shouted(s);
    }),
    ("include.path, relative", |s| {
        put(&s.clone, ".git/more", "[core]\nexcludesFile = near/by\n");
        put(&s.dir, "near/by", "new\n");
        s.set("include.path", "more");
    }),
    (
        "index.threads, recordEndOfIndexEntries, recordOffsetTable",
        |s| {
            s.set("index.threads", "2");
            s.set("index.recordEndOfIndexEntries", "true");
            s.set("index.recordOffsetTable", "true");
            s.set("core.preloadIndex", "false");
            git(&s.dir, &["update-index", "--force-write-index"]);
        },
    ),
    (
        "diff.renames, relative, orderFile, external, noPrefix",
        |s| {
            s.set("diff.renames", "copies");
            s.set("diff.relative", "true");
            s.set("diff.orderFile", ".gitignore");
            s.set("diff.external", "false");
            s.set("diff.noPrefix", "true");
            s.set("diff.autoRefreshIndex", "false");
            git(&s.dir, &["mv", "about", "moved"]);
        },
    ),
    #[cfg(unix)]
    ("core.protectHFS and protectNTFS, names they refuse", |s| {
        s.set("core.protectHFS", "true");
        s.set("core.protectNTFS", "true");
        put(&s.dir, "git~1", "mine\n");
        put(&s.dir, "near/.g\u{200c}it", "mine\n");
        put(&s.dir, "a\\b", "mine\n");
    }),
    ("core.useReplaceRefs=true, HEAD replaced", |s| {
        put(&s.dir, "about", "other\n");
        git(&s.dir, &["commit", "-qam", "other"]);
        git(&s.dir, &["replace", "HEAD", "HEAD~1"]);
    }),
    ("core.useReplaceRefs=false, HEAD replaced", |s| {
        put(&s.dir, "about", "other\n");
        git(&s.dir, &["commit", "-qam", "other"]);
        git(&s.dir, &["replace", "HEAD", "HEAD~1"]);
        s.set("core.useReplaceRefs", "false");
    }),
    ("filter.<driver>.clean, one that fails", |s| {
        put(&s.clone, ".git/info/attributes", "about filter=up\n");
        shouted(s);
        let late = s.dir.join("a.log");
        let fails = format!("test ! -e '{}' && cat", late.display());
        s.set("filter.up.clean", &fails);
    }),
    ("core.sparseCheckout=true, no rules", |s| {
        s.set("core.sparseCheckout", "true");
        put(&s.dir, "about", "mine\n");
    }),
    ("core.sparseCheckout=true, skip-worktree by hand", |s| {
        s.set("core.sparseCheckout", "true");
        git(&s.dir, &["update-index", "--skip-worktree", "about"]);
        put(&s.dir, "about", "mine\n");
    }),
    ("core.logAllRefUpdates=false", |s| {
        s.set("core.logAllRefUpdates", "false")
    }),
];

const WITH_MODULE: &[Row] = &[
    ("module untracked, nothing set", module_new),
    ("module edited, nothing set", module_edit),
    ("module moved, nothing set", module_moved),
    ("module untracked, submodule.ignore=untracked", |s| {
        s.set("submodule.mod.ignore", "untracked");
        module_new(s);
    }),
    ("module edited, submodule.ignore=dirty", |s| {
        s.set("submodule.mod.ignore", "dirty");
        module_edit(s);
    }),
    ("module moved, submodule.ignore=dirty", |s| {
        s.set("submodule.mod.ignore", "dirty");
        module_moved(s);
    }),
    ("module moved, submodule.ignore=all", |s| {
        s.set("submodule.mod.ignore", "all");
        module_moved(s);
    }),
    ("module moved and staged, submodule.ignore=all", |s| {
        s.set("submodule.mod.ignore", "all");
        module_moved(s);
        git(&s.dir, &["add", "-f", "mod"]);
    }),
    ("module edited, .gitmodules ignore=dirty", |s| {
        in_gitmodules(s, "dirty");
        module_edit(s);
    }),
    ("module moved, .gitmodules ignore=all", |s| {
        in_gitmodules(s, "all");
        module_moved(s);
    }),
    ("module moved, .gitmodules ignore=all, config none", |s| {
        in_gitmodules(s, "all");
        s.set("submodule.mod.ignore", "none");
        module_moved(s);
    }),
    ("module moved, diff.ignoreSubmodules=all", |s| {
        s.set("diff.ignoreSubmodules", "all");
        module_moved(s);
    }),
    ("module edited, diff.ignoreSubmodules=dirty", |s| {
        s.set("diff.ignoreSubmodules", "dirty");
        module_edit(s);
    }),
    (
        "module moved, diff.ignoreSubmodules=all, submodule.ignore=none",
        |s| {
            s.set("diff.ignoreSubmodules", "all");
            s.set("submodule.mod.ignore", "none");
            module_moved(s);
        },
    ),
    (
        "module moved, diff.ignoreSubmodules=none, submodule.ignore=all",
        |s| {
            s.set("diff.ignoreSubmodules", "none");
            s.set("submodule.mod.ignore", "all");
            module_moved(s);
        },
    ),
    ("module untracked, showUntrackedFiles=no in it", |s| {
        git(&module(s), &["config", "status.showUntrackedFiles", "no"]);
        module_new(s);
    }),
    ("module untracked, showUntrackedFiles=no", |s| {
        s.set("status.showUntrackedFiles", "no");
        module_new(s);
    }),
    ("module edited, submodule.active none", |s| {
        s.set("submodule.mod.active", "false");
        module_edit(s);
    }),
    ("module edited, no .gitmodules entry", |s| {
        git(&s.dir, &["rm", "-qf", "--cached", ".gitmodules"]);
        std::fs::remove_file(s.dir.join(".gitmodules")).unwrap();
        git(&s.dir, &["commit", "-qm", "no entry"]);
        module_edit(s);
    }),
];

#[cfg(unix)]
fn chmod(at: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A tracked file whose name is composed, and beside it a file whose name is
/// the same taken apart, on a disk that tells them apart.
fn composed(s: &Seat) {
    put(&s.dir, "\u{e9}", "one\n");
    git(&s.dir, &["add", "\u{e9}"]);
    git(&s.dir, &["commit", "-qm", "composed"]);
    put(&s.dir, "e\u{301}", "mine\n");
    put(&s.dir, "o\u{308}", "mine\n");
}

/// The rows in which the jj engine says of these files, beside what git says,
/// that they are edited: it looks at more than git was told to.
const MORE_FROM_JJ: &[(&str, &[&str])] = &[
    ("core.checkStat=minimal", &["about"]),
    (
        "core.fsmonitor=a hook, nothing changed",
        &["about", "edited", "staged"],
    ),
];

/// The rows in which git compares `about` with nothing, and says nothing of it.
const UNCOMPARED: &[&str] = &["core.ignoreStat=true", "assume-unchanged", "skip-worktree"];

fn paths(records: &[String]) -> BTreeSet<String> {
    let path = |record: &String| match record.strip_prefix("from ") {
        Some(path) => path.to_owned(),
        None => record[3..].to_owned(),
    };
    records.iter().map(path).collect()
}

/// What of `s` the engine says otherwise than git, an empty text for nothing.
fn told_otherwise(s: &Seat, name: &str) -> String {
    let checkout = crate::vcs::vcs_for(crate::manifest::VcsType::Git).open(&s.dir);
    let on_jj = cfg!(feature = "jj-engine");
    if on_jj && name.starts_with("attr.tree") {
        return match checkout {
            Err(refused) if format!("{refused:#}").contains("attr.tree") => String::new(),
            other => format!("not refused over attr.tree: {other:?}"),
        };
    }
    let checkout = checkout.unwrap();
    let view = match checkout.view() {
        Ok(view) => view,
        Err(e) => return format!("does not read: {e:#}"),
    };
    let (uncompared, seen): (Vec<_>, Vec<_>) = view
        .edits
        .iter()
        .partition(|edit| matches!(edit.kind, EditKind::NotCompared(_)));
    let seen: BTreeSet<String> = seen.into_iter().map(|edit| edit.path.clone()).collect();
    let more = MORE_FROM_JJ.iter().filter(|(row, _)| on_jj && *row == name);
    let more = more.flat_map(|(_, paths)| paths.iter().map(ToString::to_string));
    let wanted: BTreeSet<String> = paths(&s.status(&["-uall"]))
        .into_iter()
        .chain(more)
        .collect();
    let mut said = String::new();
    if seen != wanted {
        said += &format!("sees {seen:?}, git {wanted:?}; ");
    }
    let uncompared: Vec<&str> = uncompared.iter().map(|edit| edit.path.as_str()).collect();
    let is_named = uncompared.contains(&"about");
    if is_named != UNCOMPARED.contains(&name) {
        said += &format!("says it compares all but {uncompared:?}; ");
    }
    let of_git = s.status(&["-unormal", "--ignored"]);
    let of_git: Vec<String> = of_git.into_iter().filter(|r| r.starts_with("!!")).collect();
    let of_git = paths(&of_git);
    let ignored = checkout.ignored().unwrap();
    let is_below =
        |path: &str, above: &str| path == above || above.ends_with('/') && path.starts_with(above);
    let agree = ignored
        .iter()
        .all(|path| of_git.iter().any(|above| is_below(path, above)))
        && of_git
            .iter()
            .all(|above| ignored.iter().any(|path| is_below(path, above)));
    if !agree {
        said += &format!("ignored {ignored:?}, git {of_git:?}; ");
    }
    said
}

#[test]
fn a_checkout_reads_as_git_reads_it_under_each_setting() {
    let plain = PLAIN.iter().map(|row| (Seat::new as fn() -> Seat, row));
    let with_module = WITH_MODULE.iter();
    let with_module = with_module.map(|row| (Seat::with_module as fn() -> Seat, row));
    let mut wrong = Vec::new();
    for (new, (name, setup)) in plain.chain(with_module) {
        let s = new();
        setup(&s);
        s.work();
        let said = told_otherwise(&s, name);
        if !said.is_empty() {
            wrong.push(format!("{name}: {said}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
