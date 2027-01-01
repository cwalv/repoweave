//! A clone that was made without all texts: what it lacks, and how it gets that.

use super::checkouts::{files_of, git, is_sparse, outside_the_rules};
use super::{topology, GitVcs};
use crate::tree_path::TreePath;
use crate::vcs::{CommitId, Files, Lacks, VcsError, Wanted};
use crate::whose::change::StoreAt;
use crate::workspace::quoted;
use std::collections::BTreeSet;
use std::path::Path;

const ATTRIBUTES: &str = ".gitattributes";

/// Whether the config of `store` has a remote that is to give what it lacks.
pub(super) fn is_partial(store: &Path) -> Result<bool, VcsError> {
    let config = store.join("config");
    let text = std::fs::read(&config);
    let text = text.map_err(|e| VcsError::unreadable(&config, format!("{e:#}")))?;
    Ok(String::from_utf8_lossy(&text).lines().any(|line| {
        let key = line.rsplit_once(']').map_or(line, |(_, key)| key);
        let key = key.trim_start().to_ascii_lowercase();
        key.starts_with("promisor") || key.starts_with("partialclone")
    }))
}

/// How a tree is written of an index in `store`. Git looks for every text that the
/// index names, and a partial clone needn't have those that nobody changed.
pub(super) fn write_tree(store: &Path) -> Result<&'static [&'static str], VcsError> {
    Ok(match is_partial(store)? {
        true => &["write-tree", "--missing-ok"],
        false => &["write-tree"],
    })
}

/// `paths` and each file above one that says how git writes it.
fn with_attributes(mut paths: BTreeSet<TreePath>) -> BTreeSet<TreePath> {
    let above = paths.iter().flat_map(TreePath::above);
    let above = above.map(|folder| folder.join(ATTRIBUTES.as_bytes()));
    let above: Vec<_> = above.chain([ATTRIBUTES.into()]).collect();
    paths.extend(above);
    paths
}

/// The names of what `store` lacks of `sides`, at `paths` or at all where there are
/// none of those.
fn missing(
    store: &Path,
    sides: &[Files],
    paths: &BTreeSet<TreePath>,
    more: &[&str],
) -> Result<BTreeSet<String>, VcsError> {
    let sides: Vec<&str> = sides.iter().map(Files::as_str).collect();
    let mut asked = sides.join("\n").into_bytes();
    asked.extend(b"\n--\n");
    let ends_a_line = |b: &u8| matches!(b, b'\n' | b'\r');
    // Git takes one name a line here. By none it looks through all there is.
    if !paths
        .iter()
        .any(|path| path.as_bytes().iter().any(ends_a_line))
    {
        let lines = paths.iter().map(|path| [path.as_bytes(), b"\n"].concat());
        asked.extend(lines.flatten());
    }
    // Asked for a text by its id, git before 2.45 ends at the first it lacks.
    let args = [
        "--literal-pathspecs",
        "rev-list",
        "--objects",
        "--no-walk",
        "--missing=print",
        "--stdin",
    ];
    let told = git(&[&args, more].concat(), store, &asked)?;
    let lines = told.split(|b| *b == b'\n');
    let missing = lines.filter_map(|line| line.strip_prefix(b"?"));
    Ok(missing
        .map(|id| String::from_utf8_lossy(id).into_owned())
        .collect())
}

pub(super) fn lacks_for(store: &StoreAt, wanted: &Wanted) -> Result<Lacks, VcsError> {
    let sides = wanted.sides();
    let paths = match wanted {
        Wanted::Led(_, paths) => with_attributes(paths.clone()),
        Wanted::Made(_) => BTreeSet::new(),
    };
    let missing = missing(&store.0, &sides, &paths, &[])?;
    let mut lacks = Lacks::new();
    if missing.is_empty() {
        return Ok(lacks);
    }
    let paths = match wanted {
        Wanted::Led(..) => paths,
        Wanted::Made(commit) => with_a_file(store, commit)?,
    };
    for side in &sides {
        for (path, of) in files_of(store, side, |path| paths.contains(path))? {
            let of = of.filter(|of| missing.contains(&of.id));
            if let Some(of) = of {
                lacks.entry(path).or_default().insert(of.id);
            }
        }
    }
    Ok(lacks)
}

/// The paths of which a checkout that is made of `commit` has a file, and what says
/// how those are written. Git gives it the rules of the clone's own.
fn with_a_file(store: &StoreAt, commit: &CommitId) -> Result<BTreeSet<TreePath>, VcsError> {
    let all = files_of(store, &Files::Of(commit.clone()), |_| true)?;
    let mut all: BTreeSet<TreePath> = all.into_keys().collect();
    let clone = GitVcs::work_dir_for_store(&store.0);
    if is_sparse(&clone, &topology::of(&clone)?.git_dir)? {
        for path in outside_the_rules(&clone, &all)? {
            all.remove(&path);
        }
    }
    Ok(with_attributes(all))
}

pub(super) fn gets_folders(store: &StoreAt, sides: &[Files]) -> Result<Option<String>, VcsError> {
    let but_texts = ["--filter=blob:none"];
    if !is_partial(&store.0)? || missing(&store.0, sides, &BTreeSet::new(), &but_texts)?.is_empty()
    {
        return Ok(None);
    }
    Ok(Some(format!(
        "git -C {} fetch --refetch --filter=blob:none {}",
        quoted(&GitVcs::work_dir_for_store(&store.0)),
        promises(&store.0)?
    )))
}

/// The one remote that promised `store` what it lacks.
fn promises(store: &Path) -> Result<String, VcsError> {
    let asked = |args: &[&str]| -> Result<Vec<String>, VcsError> {
        const NO_SUCH_KEY: i32 = 1;
        let told = GitVcs::run_fed(args, store, &[], &[])?;
        if !told.status.success() && told.status.code() != Some(NO_SUCH_KEY) {
            let args = args.iter().map(|arg| (*arg).to_owned()).collect();
            let said = String::from_utf8_lossy(&told.stderr).into_owned();
            return Err(VcsError::command_failed(args, store, said));
        }
        let told = String::from_utf8_lossy(&told.stdout).into_owned();
        Ok(told.split_terminator('\0').map(str::to_owned).collect())
    };
    let named = asked(&["config", "-z", "--get", "extensions.partialClone"])?;
    let set = asked(&[
        "config",
        "-z",
        "--type=bool",
        "--get-regexp",
        r"^remote\..*\.promisor$",
    ])?;
    let set = set.iter().filter_map(|line| {
        let name = line.strip_suffix("\ntrue")?;
        name.strip_prefix("remote.")?.strip_suffix(".promisor")
    });
    let all: BTreeSet<String> = set.map(str::to_owned).chain(named).collect();
    let mut all: Vec<String> = all.into_iter().collect();
    match (all.pop(), all.is_empty()) {
        (Some(one), true) => Ok(one),
        (None, _) => Err(VcsError::unreadable(
            store,
            "no remote is set to give what it lacks (git's remote.<name>.promisor)",
        )),
        (Some(last), false) => Err(VcsError::unreadable(
            store,
            format!(
                "rwv fetches what a partial clone lacks from one remote alone, and {} and {last} \
                 are both set to give it (git's remote.<name>.promisor)",
                all.join(", ")
            ),
        )),
    }
}

/// As git itself has what it lacks fetched, which takes one fetch for each text in
/// most of what reads them.
pub(super) fn fetch(store: &Path, texts: &BTreeSet<String>) -> Result<(), VcsError> {
    let remote = promises(store)?;
    let args = [
        "-c",
        "fetch.negotiationAlgorithm=noop",
        "-c",
        "gc.auto=0",
        "-c",
        "maintenance.auto=false",
        "fetch",
        "--quiet",
        "--no-tags",
        "--no-write-fetch-head",
        "--recurse-submodules=no",
        "--filter=blob:none",
        "--stdin",
        &remote,
    ];
    let ids: String = texts.iter().map(|id| format!("{id}\n")).collect();
    GitVcs::run_bytes_in(&args, store, ids.as_bytes(), &[]).map(drop)
}
