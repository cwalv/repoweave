//! How a pruning fetch meets the tags of a repo: it leaves them, or brings the
//! remote's and deletes those the remote lacks where the settings say so, each
//! kept first where nothing else holds its commit.

use super::{rwv_ref, topology, Argv, GitVcs};
use crate::vcs::{
    Backup, BackupSource, MovedTag, PrunedTag, PruningFetch, RawRefName, RemoteHandle,
    ResolvedRevisionId, VcsError,
};
use std::collections::BTreeMap;
use std::path::Path;

const TAGS: &str = "refs/tags/";

/// What the remote answered, or why it could not be fetched.
type Answer = Result<String, String>;

/// Every tag of the remote under its own name, none of them forced.
const EVERY_TAG: &str = "refs/tags/*:refs/tags/*";

/// What no fetch line of a repo's writes: tags are asked for apart, and rwv's own
/// refs are no remote's.
fn not_by_a_line() -> [String; 2] {
    [format!("^{TAGS}*"), format!("^{}/*", rwv_ref::ROOT)]
}

/// What git's settings say of tags, per remote.
pub(super) struct Settings {
    entries: Vec<(String, String)>,
    submodules: Option<LinesOfSubmodules>,
}

/// Whether a fetch line of some submodule of the repo writes tags.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LinesOfSubmodules {
    WriteTags,
    WriteNone,
}

impl Settings {
    pub(super) fn read(repo: &Path) -> Result<Self, VcsError> {
        let mut submodules = None;
        let modules = |dir: &Path| super::module_stores(&dir.join("modules"));
        let mut pending = modules(&topology::of(repo)?.common_dir);
        while let Some(store) = pending.pop() {
            pending.extend(modules(&store));
            let entries = Self::entries(&store)?;
            let mut lines = entries.iter().filter(|(key, _)| key.ends_with(".fetch"));
            submodules = match lines.any(|(_, line)| writes_tags(line)) {
                true => Some(LinesOfSubmodules::WriteTags),
                false => submodules.or(Some(LinesOfSubmodules::WriteNone)),
            };
        }
        Ok(Self {
            entries: Self::entries(repo)?,
            submodules,
        })
    }

    fn entries(repo: &Path) -> Result<Vec<(String, String)>, VcsError> {
        let keys = r"^(fetch\.prunetags|remote\..*\.(fetch|prunetags))$";
        let listing = GitVcs::run_or_absent(
            ["config", "-z", "--get-regexp", keys],
            repo,
            super::Absent::ConfigKey,
        )?;
        let entry = |entry: &str| {
            let (key, value) = entry.split_once('\n').unwrap_or((entry, "true"));
            (key.to_owned(), value.to_owned())
        };
        let listing = listing.unwrap_or_default();
        Ok(listing.split_terminator('\0').map(entry).collect())
    }

    fn all<'a>(&'a self, key: &'a str) -> impl DoubleEndedIterator<Item = &'a str> {
        let of_key = self.entries.iter().filter(move |(named, _)| named == key);
        of_key.map(|(_, value)| value.as_str())
    }

    /// Whether a fetch line of `remote` writes the repo's own branches.
    pub(super) fn writes_branches(&self, remote: &str) -> bool {
        let mut lines = self.lines(remote).into_iter();
        lines.any(|line| writes(line, super::LOCAL_BRANCH_NAMESPACE))
    }

    fn lines(&self, remote: &str) -> Vec<&str> {
        let key = format!("remote.{remote}.fetch");
        let lines = self.entries.iter().filter(|(named, _)| *named == key);
        lines.map(|(_, line)| line.as_str()).collect()
    }

    fn prunes_tags(&self, remote: &str) -> bool {
        let own = format!("remote.{remote}.prunetags");
        let says = self.all(&own).next_back();
        let says = says.or_else(|| self.all("fetch.prunetags").next_back());
        says.is_some_and(|says| {
            let says = says.to_ascii_lowercase();
            !["false", "no", "off", "0", ""].contains(&says.as_str())
        })
    }
}

/// Whether the fetch line `line` writes refs under `namespace`.
fn writes(line: &str, namespace: &str) -> bool {
    let to = line.split_once(':').map_or("", |(_, to)| to);
    let below = to.split_once('*').map(|(to, _)| to);
    to.starts_with(namespace) || below.is_some_and(|to| namespace.starts_with(to))
}

fn writes_tags(line: &str) -> bool {
    writes(line, TAGS)
}

/// What `run` answered; an error where git could not be run at all.
fn answer(run: Result<String, VcsError>) -> Result<Answer, VcsError> {
    match run {
        Ok(report) => Ok(Ok(report)),
        Err(VcsError::Failed {
            detail, ran: true, ..
        }) => Ok(Err(detail)),
        Err(e) => Err(e),
    }
}

/// The fetch of `remote`, which takes away nothing of rwv's own.
fn fetching(remote: &str, prune: &str, more: &[&str]) -> Argv {
    let mut argv = Argv::from(["-c"]).text(format!("remote.{remote}.fetch=^{}/*", rwv_ref::ROOT));
    for word in [&["fetch", prune, "--no-prune-tags"], more].concat() {
        argv = argv.text(word);
    }
    argv.text(remote)
}

/// Fetch `remote` and leave every tag as it is, in the repo and in the submodules
/// the fetch goes on into. A submodule gets the tags it lacks, since one may be the
/// only name of the commit it stands on: git hands `--tags` on into it, and not the
/// refspecs that keep the repo's own tags out of the fetch. Where a submodule's
/// remote moved a tag git ends in an error, so the fetch is then made once more
/// without tags.
pub(super) fn branches_alone(
    repo: &Path,
    remote: &str,
    settings: &Settings,
) -> Result<Answer, VcsError> {
    without_tags(repo, remote, settings, "--prune")
}

/// [`branches_alone`], which prunes no copy but that of the branch `pruned`.
pub(super) fn before_deleting(
    repo: &Path,
    remote: &str,
    settings: &Settings,
    pruned: &RawRefName,
) -> Result<Answer, VcsError> {
    if let Err(said) = without_tags(repo, remote, settings, "--no-prune")? {
        return Ok(Err(said));
    }
    // A name the remote lacks fails a fetch; a pattern does not, and what else it
    // reaches is left out by name.
    let (heads, copies) = (
        super::LOCAL_BRANCH_NAMESPACE,
        format!("refs/remotes/{remote}/"),
    );
    let more = ["--no-tags", "--refmap=", "--recurse-submodules=no"];
    let mut argv =
        fetching(remote, "--prune", &more).text(format!("+{heads}{pruned}*:{copies}{pruned}*"));
    let held = GitVcs::run(["for-each-ref", "--format=%(refname)", &copies], repo)?;
    let held = held.lines().filter_map(|copy| copy.strip_prefix(&copies));
    let of_others = |name: &&str| name.starts_with(pruned.as_str()) && *name != pruned.as_str();
    for other in held.filter(of_others) {
        argv = argv.text(format!("^{heads}{other}"));
    }
    answer(GitVcs::run_logged(argv, repo))
}

fn without_tags(
    repo: &Path,
    remote: &str,
    settings: &Settings,
    prune: &str,
) -> Result<Answer, VcsError> {
    let lines = settings.lines(remote);
    if settings.submodules == Some(LinesOfSubmodules::WriteNone) && !lines.is_empty() {
        let mut argv = Argv::from(["fetch", "--tags", prune, "--no-prune-tags"]).text(remote);
        for line in lines.into_iter().map(str::to_owned).chain(not_by_a_line()) {
            argv = argv.text(line);
        }
        if let Ok(report) = answer(GitVcs::run_logged(argv, repo))? {
            return Ok(Ok(report));
        }
    }
    let mut words = vec!["-c".to_owned(), format!("remote.{remote}.fetch=^{TAGS}*")];
    words.extend(fetching(remote, prune, &["--no-tags"]).into_words());
    answer(GitVcs::run_logged(words, repo))
}

/// A submodule's own fetch, from the remotes `remotes` it has: it follows the
/// commits with the tags it lacks, and moves and deletes none.
pub(super) fn following(remotes: &[String]) -> Argv {
    let mut words = Vec::new();
    for (remote, line) in remotes
        .iter()
        .flat_map(|remote| not_by_a_line().map(|line| (remote, line)))
    {
        words.extend(["-c".to_owned(), format!("remote.{remote}.fetch={line}")]);
    }
    words.extend(["fetch", "--quiet", "--no-prune-tags"].map(str::to_owned));
    Argv::from(words)
}

/// Fetch `remote` with its tags, and note in `done` those it has elsewhere than
/// the repo and those deleted because it lacks them. The tags are asked for apart
/// where one fetch would take a tag of the repo's along: where a fetch line writes
/// tags, or a submodule would be brought them too, or it was refused one.
pub(super) fn with_tags(
    repo: &Path,
    remote: &str,
    settings: &Settings,
    done: &mut PruningFetch,
) -> Result<Answer, VcsError> {
    let mut fetched = None;
    let a_line_writes_tags = settings.lines(remote).into_iter().any(writes_tags);
    if settings.submodules.is_none() && !a_line_writes_tags {
        fetched = answer(GitVcs::run_logged(
            fetching(remote, "--prune", &["--tags"]),
            repo,
        ))?
        .ok();
    }
    let report = match fetched {
        Some(report) => report,
        None => {
            let report = match branches_alone(repo, remote, settings)? {
                Ok(report) => report,
                Err(said) => return Ok(Err(said)),
            };
            match tags_apart(repo, remote, &["--no-prune", "--no-write-fetch-head"])? {
                Ok(lines) => done.moved_tags.extend(moved(repo, remote, &lines)?),
                Err(said) => return Ok(Err(said)),
            }
            report
        }
    };
    if settings.prunes_tags(remote) {
        match tags_apart(repo, remote, &["--dry-run", "--prune"])? {
            Ok(lines) => prune(repo, remote, &lines, &mut done.pruned_tags)?,
            Err(said) => return Ok(Err(said)),
        }
    }
    Ok(Ok(report))
}

/// One tag of a fetch as git lists it: what became of it, what the repo and what
/// the remote has it at.
struct Line {
    flag: String,
    held: String,
    has: String,
    tag: String,
}

/// Fetch the tags of `remote` and nothing else, and list what became of each;
/// what git said, where it was not only refused some.
fn tags_apart(
    repo: &Path,
    remote: &str,
    how: &[&str],
) -> Result<Result<Vec<Line>, String>, VcsError> {
    let mut argv = Argv::from(["fetch", "--porcelain", "--no-tags", "--refmap="])
        .text("--recurse-submodules=no")
        .text("--no-auto-maintenance");
    for word in how {
        argv = argv.text(word);
    }
    let output = super::git_command()
        .args(argv.text(remote).text(EVERY_TAG))
        .current_dir(repo)
        .output()
        .map_err(|e| VcsError::io("failed to spawn git fetch".to_owned(), e))?;
    let listed = String::from_utf8_lossy(&output.stdout);
    let line = |line: &str| {
        let [flag, held, has, refname] = line.splitn(4, ' ').collect::<Vec<_>>()[..] else {
            return None;
        };
        Some(Line {
            flag: flag.to_owned(),
            held: held.to_owned(),
            has: has.to_owned(),
            tag: refname.strip_prefix(TAGS)?.to_owned(),
        })
    };
    let lines: Vec<Line> = listed.lines().filter_map(line).collect();
    let is_absent = |id: &str| id.bytes().all(|b| b == b'0');
    let refused: Vec<&Line> = lines.iter().filter(|line| line.flag == "!").collect();
    let only_moved = !refused.is_empty() && refused.iter().all(|line| !is_absent(&line.held));
    Ok(match output.status.success() || only_moved {
        true => Ok(lines),
        false => Err(String::from_utf8_lossy(&output.stderr).into_owned()),
    })
}

/// The tags among `lines` that git left where they were, the remote having them
/// elsewhere.
fn moved(repo: &Path, remote: &str, lines: &[Line]) -> Result<Vec<MovedTag>, VcsError> {
    let peeled = |id: &str| {
        let id = format!("{id}^{{}}");
        GitVcs::run_trimmed(Argv::from(["rev-parse", "--verify"]).text(id), repo)
    };
    let refused = lines.iter().filter(|line| line.flag == "!");
    refused
        .map(|line| {
            Ok(MovedTag {
                remote: RemoteHandle::new(remote),
                tag: line.tag.clone(),
                from: peeled(&line.held)?,
                to: peeled(&line.has)?,
            })
        })
        .collect()
}

/// Delete the tags `lines` lists as gone, each only where it stands as listed, its
/// commit kept first where nothing else holds it. One that names no commit stays,
/// for no restore point can keep what it names.
fn prune(
    repo: &Path,
    remote: &str,
    lines: &[Line],
    pruned: &mut Vec<PrunedTag>,
) -> Result<(), VcsError> {
    let mut going: Vec<&Line> = lines.iter().filter(|line| line.flag == "-").collect();
    while let Some(line) = going.last() {
        let Some(tip) = GitVcs::ref_tip(repo, &line.held)? else {
            going.pop();
            continue;
        };
        let tag = &line.tag;
        let names: Vec<&str> = going.iter().map(|line| line.tag.as_str()).collect();
        let kept = keep(repo, tag, &tip, &names)?;
        let refname = format!("{TAGS}{tag}");
        let delete = Argv::from(["update-ref", "-d"]).text(&refname);
        match GitVcs::run(delete.text(&line.held), repo) {
            Ok(_) => pruned.push(PrunedTag {
                remote: RemoteHandle::new(remote),
                tag: tag.clone(),
                was: line.held.clone(),
                kept,
            }),
            Err(e) => {
                let stands = Argv::from(["rev-parse", "--verify", "--quiet"]).text(&refname);
                let stands = GitVcs::run_or_absent(stands, repo, super::Absent::Revision)?;
                if stands.is_some_and(|at| at.trim() == line.held) {
                    return Err(e);
                }
            }
        }
        going.pop();
    }
    Ok(())
}

/// The restore point that keeps `tip`, which `tag` is about to leave; none where a
/// ref besides the tags `going` holds it.
fn keep(
    repo: &Path,
    tag: &str,
    tip: &ResolvedRevisionId,
    going: &[&str],
) -> Result<Option<Backup>, VcsError> {
    let mut walk = Argv::from(["rev-list", "--max-count=1"]).text(tip.id().as_str());
    walk = walk.text("--not");
    for tag in going {
        walk = walk.text(format!("--exclude={TAGS}{tag}"));
    }
    if GitVcs::run(walk.text("--glob=refs/*").text("--"), repo)?.is_empty() {
        return Ok(None);
    }
    let source = BackupSource::Branch(RawRefName::new(format!("tags/{tag}")));
    GitVcs::write_backup_ref(repo, &source, tip, None).map(Some)
}

/// Keep the commit each of `tags` is about to leave, by tag, where nothing else
/// holds it.
pub(super) fn keep_moving(
    repo: &Path,
    tags: &[MovedTag],
) -> Result<BTreeMap<String, Backup>, VcsError> {
    let mut going: Vec<&str> = tags.iter().map(|tag| tag.tag.as_str()).collect();
    let mut kept = BTreeMap::new();
    for moving in tags.iter().rev() {
        if let Some(tip) = GitVcs::ref_tip(repo, &moving.from)? {
            let point = keep(repo, &moving.tag, &tip, &going)?;
            kept.extend(point.map(|point| (moving.tag.clone(), point)));
        }
        going.pop();
    }
    Ok(kept)
}
