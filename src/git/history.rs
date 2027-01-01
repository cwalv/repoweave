use super::records::failed;
use super::{git_command, Argv};
use crate::vcs::{
    Annotation, CommitId, CommitInfo, CommittedFile, ContentAt, DerivedContentPolicy, History,
    PatchEquivalents, Range, Relation, Spelled, VcsError,
};
use std::collections::{BTreeSet, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::{Mutex, PoisonError};

const COPIED_FROM: &str = "(cherry picked from commit ";

#[derive(Debug, Default)]
struct Memo {
    relations: HashMap<(CommitId, CommitId), Relation>,
    merge_bases: HashMap<(CommitId, CommitId), Vec<CommitId>>,
    commits: HashMap<Range, Vec<CommitInfo>>,
    files: HashMap<(String, String), Option<Vec<u8>>>,
    trees: HashMap<CommitId, Vec<CommittedFile>>,
    changed: HashMap<(CommitId, CommitId), Vec<String>>,
    equivalents: HashMap<(Vec<CommitId>, Range), PatchEquivalents>,
}

/// A store's history, read through git with replace refs ignored.
///
/// Answers are kept for the life of the store, except in a shallow store,
/// where a fetch that deepens it can change them.
#[derive(Debug)]
pub(super) struct GitHistory {
    run_in: PathBuf,
    common_dir: PathBuf,
    memo: Mutex<Memo>,
}

impl GitHistory {
    /// Where git runs: the checkout the store was opened through, while it
    /// stands, which attributes are read from; else the store itself.
    fn run_in(&self) -> &Path {
        match self.run_in.exists() {
            true => &self.run_in,
            false => &self.common_dir,
        }
    }

    pub(super) fn new(run_in: &Path, common_dir: &Path) -> Self {
        Self {
            run_in: run_in.to_path_buf(),
            common_dir: common_dir.to_path_buf(),
            memo: Mutex::default(),
        }
    }

    fn remembered<K, V: Clone>(
        &self,
        table: impl Fn(&mut Memo) -> &mut HashMap<K, V>,
        key: K,
        read: impl FnOnce() -> Result<V, VcsError>,
    ) -> Result<V, VcsError>
    where
        K: std::hash::Hash + Eq,
    {
        let lock = || self.memo.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(answer) = table(&mut lock()).get(&key) {
            return Ok(answer.clone());
        }
        let answer = read()?;
        if !self.common_dir.join("shallow").exists() {
            table(&mut lock()).insert(key, answer.clone());
        }
        Ok(answer)
    }

    fn output(&self, args: &[&str], input: &[u8]) -> Result<Output, VcsError> {
        output_in(self.run_in(), args, input)
    }

    /// `args`' output, or, where git fails, `NotInStore` for the first of
    /// `ids` the store lacks.
    fn run(&self, args: &[&str], ids: &[&CommitId], input: &[u8]) -> Result<Vec<u8>, VcsError> {
        let output = self.output(args, input)?;
        if output.status.success() {
            return Ok(output.stdout);
        }
        self.absent(ids)?;
        Err(failed(
            args,
            self.run_in(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ))
    }

    fn absent(&self, ids: &[&CommitId]) -> Result<(), VcsError> {
        if ids.is_empty() {
            return Ok(());
        }
        let asked: Vec<CommitId> = ids.iter().map(|id| (*id).clone()).collect();
        let Ok(held) = self.read_held(&asked) else {
            return Ok(());
        };
        match asked.into_iter().find(|id| !held.contains(id)) {
            Some(id) => Err(VcsError::NotInStore {
                repo: self.run_in().to_path_buf(),
                id: id.to_string(),
            }),
            None => Ok(()),
        }
    }

    fn text(&self, args: &[&str], bytes: Vec<u8>) -> Result<String, VcsError> {
        String::from_utf8(bytes)
            .map_err(|_| failed(args, self.run_in(), "git output not valid UTF-8".to_owned()))
    }

    fn id(&self, args: &[&str], printed: &str) -> Result<CommitId, VcsError> {
        CommitId::parse(printed.trim()).map_err(|e| failed(args, self.run_in(), format!("{e:#}")))
    }

    fn read_relation(&self, a: &CommitId, b: &CommitId) -> Result<Relation, VcsError> {
        let sides = format!("{a}...{b}");
        let args = ["rev-list", "--left-right", "--count", sides.as_str(), "--"];
        let out = self.run(&args, &[a, b], &[])?;
        let out = self.text(&args, out)?;
        let counts: Vec<u32> = out
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map_err(|_| failed(&args, self.run_in(), format!("unreadable: {out}")))?;
        let [ahead, behind] = counts[..] else {
            return Err(failed(&args, self.run_in(), format!("unreadable: {out}")));
        };
        Ok(match (ahead, behind) {
            (0, 0) => Relation::Same,
            (ahead, 0) => Relation::Ahead(ahead),
            (0, behind) => Relation::Behind(behind),
            (ahead, behind) => match self.merge_bases(a, b)?.is_empty() {
                true => Relation::Unrelated,
                false => Relation::Diverged { ahead, behind },
            },
        })
    }

    fn read_merge_bases(&self, a: &CommitId, b: &CommitId) -> Result<Vec<CommitId>, VcsError> {
        let args = ["merge-base", "--all", a.as_str(), b.as_str()];
        let output = self.output(&args, &[])?;
        if !output.status.success() {
            self.absent(&[a, b])?;
            if output.status.code() == Some(1) {
                return Ok(Vec::new());
            }
            return Err(failed(
                &args,
                self.run_in(),
                String::from_utf8_lossy(&output.stderr).into_owned(),
            ));
        }
        self.text(&args, output.stdout)?
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| self.id(&args, line))
            .collect()
    }

    fn read_commits(&self, range: &Range) -> Result<Vec<CommitInfo>, VcsError> {
        if range.to.is_empty() {
            return Ok(Vec::new());
        }
        let mut args = vec![
            "-c",
            "log.showSignature=false",
            "--literal-pathspecs",
            "log",
            "-z",
            "--no-color",
            "--topo-order",
            "--format=%H%x1f%P%x1f%s%x1f%an <%ae> %at%x1f%(trailers:only,unfold)%x1f%B",
        ];
        if range.first_parent {
            args.push("--first-parent");
        }
        let newest = range.newest.map(|n| format!("--max-count={n}"));
        if let Some(newest) = &newest {
            args.push(newest);
        }
        if !range.touching.is_empty() {
            args.push("--full-history");
        }
        args.extend(["--stdin", "--"]);
        args.extend(range.touching.iter().map(String::as_str));
        let revisions: String = range
            .to
            .iter()
            .map(|id| format!("{id}\n"))
            .chain(range.excluding.iter().map(|id| format!("^{id}\n")))
            .collect();
        let ids: Vec<&CommitId> = range.to.iter().chain(&range.excluding).collect();
        let out = self.run(&args, &ids, revisions.as_bytes())?;
        let out = String::from_utf8_lossy(&out);
        out.split('\0')
            .filter(|record| !record.trim().is_empty())
            .map(|record| self.commit_info(&args, record.trim_start_matches('\n')))
            .collect()
    }

    fn commit_info(&self, args: &[&str], record: &str) -> Result<CommitInfo, VcsError> {
        let mut fields = record.splitn(6, '\x1f');
        let mut next = || {
            fields
                .next()
                .ok_or_else(|| failed(args, self.run_in(), format!("unreadable: {record:?}")))
        };
        let id = self.id(args, next()?)?;
        let parents = next()?
            .split_whitespace()
            .map(|parent| self.id(args, parent))
            .collect::<Result<_, _>>()?;
        let summary = next()?.to_owned();
        let authored = next()?.to_owned();
        let annotations: Vec<Annotation> = next()?
            .lines()
            .filter_map(|line| line.split_once(": "))
            .map(|(key, value)| Annotation {
                key: key.to_owned().into(),
                value: value.to_owned(),
            })
            .collect();
        let body = next()?;
        let copied_from = body
            .lines()
            .rev()
            .find_map(|line| line.trim().strip_prefix(COPIED_FROM)?.strip_suffix(')'))
            .map(|copied| self.id(args, copied))
            .transpose()?;
        let message = body
            .lines()
            .filter(|line| {
                !annotations
                    .iter()
                    .any(|a| *line == format!("{}: {}", a.key, a.value))
            })
            .collect::<Vec<_>>()
            .join("\n")
            .trim_end()
            .to_owned();
        Ok(CommitInfo {
            id,
            parents,
            summary,
            authored,
            message,
            annotations,
            copied_from,
        })
    }

    fn read_each(&self, of: &[(ContentAt<'_>, &str)]) -> Result<Vec<Option<Vec<u8>>>, VcsError> {
        if of.is_empty() {
            return Ok(Vec::new());
        }
        let args = ["cat-file", "--batch"];
        let ids: Vec<&CommitId> = of
            .iter()
            .filter_map(|(at, _)| match at {
                ContentAt::Commit(commit) => Some(*commit),
                ContentAt::Tree(_) => None,
            })
            .collect();
        let asked: String = of
            .iter()
            .map(|(at, path)| {
                let name = name_of(at);
                let kind = match at {
                    ContentAt::Commit(_) => "commit",
                    ContentAt::Tree(_) => "tree",
                };
                format!("{name}^{{{kind}}}\n{name}:{path}\n")
            })
            .collect();
        let out = self.run(&args, &ids, asked.as_bytes())?;
        let mut objects = Objects::new(&out);
        let mut read = Vec::with_capacity(of.len());
        for (at, path) in of {
            let name = name_of(at);
            if objects.next(&args, self.run_in())?.is_none() {
                return Err(VcsError::NotInStore {
                    repo: self.run_in().to_path_buf(),
                    id: name.to_owned(),
                });
            }
            read.push(match objects.next(&args, self.run_in())? {
                Some((header, body)) => {
                    (header.split(' ').nth(1) == Some("blob")).then(|| body.to_vec())
                }
                None => {
                    self.lost_entry(name, path)?;
                    None
                }
            });
        }
        Ok(read)
    }

    /// The bytes of each path in the tree beside it, those not yet known read
    /// with one git.
    fn each(&self, of: &[(ContentAt<'_>, &str)]) -> Result<Vec<Option<Vec<u8>>>, VcsError> {
        let key = |(at, path): &(ContentAt<'_>, &str)| (name_of(at).to_owned(), (*path).to_owned());
        let lock = || self.memo.lock().unwrap_or_else(PoisonError::into_inner);
        let mut found: Vec<Option<Option<Vec<u8>>>> = {
            let memo = lock();
            of.iter()
                .map(|one| memo.files.get(&key(one)).cloned())
                .collect()
        };
        let unread: Vec<(ContentAt<'_>, &str)> = of
            .iter()
            .zip(&found)
            .filter(|(_, found)| found.is_none())
            .map(|(one, _)| *one)
            .collect();
        let mut read = self.read_each(&unread)?.into_iter();
        let remember = !self.common_dir.join("shallow").exists();
        for (one, slot) in of.iter().zip(found.iter_mut()) {
            if slot.is_none() {
                let bytes = read.next().expect("one answer per path asked");
                if remember {
                    lock().files.insert(key(one), bytes.clone());
                }
                *slot = Some(bytes);
            }
        }
        Ok(found.into_iter().flatten().collect())
    }

    fn read_held(&self, of: &[CommitId]) -> Result<BTreeSet<CommitId>, VcsError> {
        if of.is_empty() {
            return Ok(BTreeSet::new());
        }
        let asked: String = of.iter().map(|id| format!("{id}^{{commit}}\n")).collect();
        let args = ["cat-file", "--batch-check=%(objectname)"];
        let out = self.run(&args, &[], asked.as_bytes())?;
        let answers = self.text(&args, out)?;
        Ok(of
            .iter()
            .zip(answers.lines())
            .filter(|(_, line)| !line.ends_with(" missing") && !line.ends_with(" ambiguous"))
            .map(|(id, _)| id.clone())
            .collect())
    }

    /// `NotInStore` for the object `path` names in `at`'s tree when the tree
    /// names one: its tree holds it and the store does not.
    fn lost_entry(&self, at: &str, path: &str) -> Result<(), VcsError> {
        let entry = format!("{at}:{path}");
        let args = [
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            entry.as_str(),
        ];
        let output = self.output(&args, &[])?;
        if !output.status.success() {
            return Ok(());
        }
        Err(VcsError::NotInStore {
            repo: self.run_in().to_path_buf(),
            id: String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        })
    }

    fn read_files(&self, at: &CommitId) -> Result<Vec<CommittedFile>, VcsError> {
        let listing_args = ["ls-tree", "-r", "-z", "--full-tree", at.as_str()];
        let listing = self.run(&listing_args, &[at], &[])?;
        let mut entries: Vec<(String, String)> = Vec::new();
        for record in listing.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            let record = std::str::from_utf8(record).map_err(|_| {
                failed(
                    &listing_args,
                    self.run_in(),
                    "a path is not UTF-8".to_owned(),
                )
            })?;
            let (meta, path) = record.split_once('\t').ok_or_else(|| {
                failed(
                    &listing_args,
                    self.run_in(),
                    format!("unreadable: {record}"),
                )
            })?;
            let mut fields = meta.split(' ');
            if let (Some("blob"), Some(oid)) = (fields.nth(1), fields.next()) {
                entries.push((path.to_owned(), oid.to_owned()));
            }
        }
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let args = ["cat-file", "--batch"];
        let wanted: String = entries.iter().map(|(_, oid)| format!("{oid}\n")).collect();
        let blobs = self.run(&args, &[], wanted.as_bytes())?;
        let mut objects = Objects::new(&blobs);
        entries
            .into_iter()
            .map(|(path, oid)| match objects.next(&args, self.run_in())? {
                Some((_, body)) => Ok(CommittedFile {
                    path,
                    content: body.to_vec(),
                }),
                None => Err(VcsError::NotInStore {
                    repo: self.run_in().to_path_buf(),
                    id: oid,
                }),
            })
            .collect()
    }

    fn read_changed_paths(&self, from: &CommitId, to: &CommitId) -> Result<Vec<String>, VcsError> {
        let args = [
            "diff",
            "--name-only",
            "--no-renames",
            "-z",
            from.as_str(),
            to.as_str(),
            "--",
        ];
        let out = self.run(&args, &[from, to], &[])?;
        Ok(self
            .text(&args, out)?
            .split('\0')
            .filter(|f| !f.is_empty())
            .map(str::to_owned)
            .collect())
    }

    fn patch_ids(&self, patches: &[u8]) -> Result<Vec<(String, CommitId)>, VcsError> {
        let args = ["patch-id", "--stable"];
        let out = self.run(&args, &[], patches)?;
        self.text(&args, out)?
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(patch, commit)| Ok((patch.to_owned(), self.id(&args, commit)?)))
            .collect()
    }

    fn patches(&self, commits: &[CommitId]) -> Result<Vec<u8>, VcsError> {
        if commits.is_empty() {
            return Ok(Vec::new());
        }
        let mut args = vec![
            "log",
            "-p",
            "--no-color",
            "--no-textconv",
            "--no-ext-diff",
            "--no-walk=unsorted",
            "--format=commit %H",
        ];
        args.extend(commits.iter().map(CommitId::as_str));
        args.push("--");
        let ids: Vec<&CommitId> = commits.iter().collect();
        self.run(&args, &ids, &[])
    }

    fn read_patch_equivalents(
        &self,
        of: &[CommitId],
        among: &Range,
    ) -> Result<PatchEquivalents, VcsError> {
        let among: Vec<CommitId> = self.commits(among)?.into_iter().map(|c| c.id).collect();
        let theirs = self.patch_ids(&self.patches(&among)?)?;
        let mine = self.patch_ids(&self.patches(of)?)?;
        let mut found = PatchEquivalents::default();
        for commit in of {
            let twin = mine
                .iter()
                .find(|(_, c)| c == commit)
                .and_then(|(patch, _)| theirs.iter().find(|(p, _)| p == patch));
            match twin {
                Some((_, twin)) => found.matched.push((commit.clone(), twin.clone())),
                None => found.unmatched.push(commit.clone()),
            }
        }
        let (Some(newest), Some(oldest)) = (of.first(), of.last()) else {
            return Ok(found);
        };
        let Some(base) = self
            .commits(&Range {
                to: vec![oldest.clone()],
                first_parent: true,
                ..Range::default()
            })?
            .first()
            .and_then(|c| c.parents.first().cloned())
        else {
            return Ok(found);
        };
        let args = [
            "diff",
            "--no-color",
            "--no-textconv",
            "--no-ext-diff",
            base.as_str(),
            newest.as_str(),
            "--",
        ];
        let combined = self.run(&args, &[&base, newest], &[])?;
        if !combined.iter().all(u8::is_ascii_whitespace) {
            let args = ["patch-id", "--stable"];
            let out = self.run(&args, &[], &combined)?;
            if let Some(patch) = self.text(&args, out)?.split_whitespace().next() {
                found.combined = theirs
                    .iter()
                    .find(|(p, _)| p == patch)
                    .map(|(_, c)| c.clone());
            }
        }
        Ok(found)
    }
}

impl GitHistory {
    /// The commit `spelled` names, refusing a spelling more than one ref
    /// answers to with different commits, by git's own rules for which refs a
    /// short name may mean.
    pub(super) fn resolve(dir: &Path, spelled: &Spelled) -> Result<Option<CommitId>, VcsError> {
        let text = spelled.as_str();
        if text.is_empty() || text.starts_with('-') {
            return Ok(None);
        }
        if CommitId::parse(text).is_err() {
            let meanings = Self::refs_named(dir, text)?;
            let commits: BTreeSet<&CommitId> = meanings.iter().map(|(_, c)| c).collect();
            match commits.len() {
                0 => {}
                1 => return Ok(commits.into_iter().next().cloned()),
                _ => {
                    return Err(VcsError::refused(
                        dir,
                        crate::vcs::Why::Ambiguous {
                            spelled: spelled.clone(),
                            meanings: meanings
                                .into_iter()
                                .map(|(spelling, commit)| crate::vcs::Meaning { spelling, commit })
                                .collect(),
                        },
                    ))
                }
            }
        }
        let deref = format!("{text}^{{commit}}");
        let args = [
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            deref.as_str(),
        ];
        let output = output_in(dir, &args, &[])?;
        if !output.status.success() {
            return Ok(None);
        }
        let printed = String::from_utf8_lossy(&output.stdout);
        CommitId::parse(printed.trim())
            .map(Some)
            .map_err(|e| failed(&args, dir, format!("{e:#}")))
    }

    fn refs_named(dir: &Path, text: &str) -> Result<Vec<(String, CommitId)>, VcsError> {
        let candidates = [
            format!("refs/{text}"),
            format!("refs/tags/{text}"),
            format!("refs/heads/{text}"),
            format!("refs/remotes/{text}"),
            format!("refs/remotes/{text}/HEAD"),
        ];
        let mut args = vec![
            "for-each-ref",
            "--format=%(refname)%00%(objecttype)%00%(objectname)%00%(*objecttype)%00%(*objectname)",
        ];
        args.extend(candidates.iter().map(String::as_str));
        let output = output_in(dir, &args, &[])?;
        if !output.status.success() {
            return Err(failed(
                &args,
                dir,
                String::from_utf8_lossy(&output.stderr).into_owned(),
            ));
        }
        let out = String::from_utf8_lossy(&output.stdout);
        let mut named = Vec::new();
        for line in out.lines() {
            let fields: Vec<&str> = line.split('\0').collect();
            let [name, kind, id, peeled_kind, peeled] = fields[..] else {
                continue;
            };
            if !candidates.iter().any(|c| c == name) {
                continue;
            }
            let commit = match (kind, peeled_kind) {
                ("commit", _) => id,
                (_, "commit") => peeled,
                _ => continue,
            };
            named.push((
                name.to_owned(),
                CommitId::parse(commit).map_err(|e| failed(&args, dir, format!("{e:#}")))?,
            ));
        }
        Ok(named)
    }
}

impl History for GitHistory {
    fn relation(&self, a: &CommitId, b: &CommitId) -> Result<Relation, VcsError> {
        if a == b {
            return Ok(Relation::Same);
        }
        let is_turned = b < a;
        let (one, other) = if is_turned { (b, a) } else { (a, b) };
        let relation = self.remembered(
            |m| &mut m.relations,
            (one.clone(), other.clone()),
            || self.read_relation(one, other),
        )?;
        Ok(match is_turned {
            true => relation.from_the_other(),
            false => relation,
        })
    }

    fn merge_bases(&self, a: &CommitId, b: &CommitId) -> Result<Vec<CommitId>, VcsError> {
        self.remembered(
            |m| &mut m.merge_bases,
            (a.clone(), b.clone()),
            || self.read_merge_bases(a, b),
        )
    }

    fn commits(&self, range: &Range) -> Result<Vec<CommitInfo>, VcsError> {
        self.remembered(
            |m| &mut m.commits,
            range.clone(),
            || self.read_commits(range),
        )
    }

    fn file_in_each(
        &self,
        at: &[ContentAt<'_>],
        path: &str,
    ) -> Result<Vec<Option<Vec<u8>>>, VcsError> {
        let of: Vec<_> = at.iter().map(|at| (*at, path)).collect();
        self.each(&of)
    }

    fn files_at(
        &self,
        at: ContentAt<'_>,
        paths: &[&str],
    ) -> Result<Vec<Option<Vec<u8>>>, VcsError> {
        let of: Vec<_> = paths.iter().map(|path| (at, *path)).collect();
        self.each(&of)
    }

    fn held(&self, of: &[CommitId]) -> Result<BTreeSet<CommitId>, VcsError> {
        self.read_held(of)
    }

    fn files(&self, at: &CommitId) -> Result<Vec<CommittedFile>, VcsError> {
        self.remembered(|m| &mut m.trees, at.clone(), || self.read_files(at))
    }

    fn merge(
        &self,
        ours: &CommitId,
        theirs: &CommitId,
        derived: &DerivedContentPolicy,
    ) -> Result<crate::vcs::Merged, VcsError> {
        let kept = super::merge_keeps(self.run_in(), derived, ours, theirs)?;
        super::GitVcs::merge_tree_resolving(self.run_in(), ours, theirs, kept)
    }

    fn changed_paths(&self, from: &CommitId, to: &CommitId) -> Result<Vec<String>, VcsError> {
        self.remembered(
            |m| &mut m.changed,
            (from.clone(), to.clone()),
            || self.read_changed_paths(from, to),
        )
    }

    fn derived_among(&self, paths: &[String], at: &CommitId) -> Result<BTreeSet<String>, VcsError> {
        super::carry_plan::derived_paths(self.run_in(), at, paths.iter())
    }

    fn diff(&self, from: &CommitId, to: &CommitId) -> Result<String, VcsError> {
        let out = self.run(
            &["diff", from.as_str(), to.as_str(), "--"],
            &[from, to],
            &[],
        )?;
        Ok(String::from_utf8_lossy(&out).trim_end().to_owned())
    }

    fn patch_equivalents(
        &self,
        of: &[CommitId],
        among: &Range,
    ) -> Result<PatchEquivalents, VcsError> {
        self.remembered(
            |m| &mut m.equivalents,
            (of.to_vec(), among.clone()),
            || self.read_patch_equivalents(of, among),
        )
    }
}

fn name_of<'a>(at: &ContentAt<'a>) -> &'a str {
    match at {
        ContentAt::Commit(commit) => commit.as_str(),
        ContentAt::Tree(tree) => tree.as_str(),
    }
}

/// The objects `cat-file --batch` printed, in the order asked.
pub(super) struct Objects<'a> {
    rest: &'a [u8],
}

impl<'a> Objects<'a> {
    pub(super) fn new(out: &'a [u8]) -> Self {
        Self { rest: out }
    }

    /// The next object's header and body, `None` for one the store lacks.
    pub(super) fn next(
        &mut self,
        args: &[&str],
        repo: &Path,
    ) -> Result<Option<(&'a str, &'a [u8])>, VcsError> {
        let newline = self
            .rest
            .iter()
            .position(|b| *b == b'\n')
            .ok_or_else(|| failed(args, repo, "an object is cut short".to_owned()))?;
        let header = std::str::from_utf8(&self.rest[..newline])
            .map_err(|_| failed(args, repo, "a header is not UTF-8".to_owned()))?;
        if header.ends_with(" missing") || header.ends_with(" ambiguous") {
            self.rest = &self.rest[newline + 1..];
            return Ok(None);
        }
        let size: usize = header
            .split(' ')
            .nth(2)
            .and_then(|n| n.parse().ok())
            .ok_or_else(|| failed(args, repo, format!("unreadable: {header}")))?;
        let body = self
            .rest
            .get(newline + 1..newline + 1 + size)
            .ok_or_else(|| failed(args, repo, format!("{header} is cut short")))?;
        self.rest = &self.rest[(newline + 1 + size + 1).min(self.rest.len())..];
        Ok(Some((header, body)))
    }
}

pub(super) fn output_in(dir: &Path, args: &[&str], input: &[u8]) -> Result<Output, VcsError> {
    let mut command = git_command();
    command
        .args(Argv::from(args.iter().copied()))
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| VcsError::io(format!("failed to spawn git {args:?}"), e))?;
    let mut stdin = child.stdin.take().expect("stdin was piped");
    let (written, output) = std::thread::scope(|s| {
        let writer = s.spawn(move || stdin.write_all(input));
        let output = child.wait_with_output();
        (writer.join().expect("stdin writer panicked"), output)
    });
    let output = output.map_err(|e| VcsError::io(format!("failed to read git {args:?}"), e))?;
    if output.status.success() {
        written.map_err(|e| VcsError::io(format!("failed to feed git {args:?}"), e))?;
    }
    Ok(output)
}

/// The commits that only the log of where `checkout` stood names: no ref leads to them,
/// nor does the log of a branch.
pub(crate) fn only_logged(checkout: &Path) -> Result<Vec<CommitId>, VcsError> {
    let logged = |of: &str| {
        let args = ["log", "-g", "--no-show-signature", "--format=%H", of, "--"];
        super::GitVcs::run(args, checkout)
    };
    let (here, on_branches) = (logged("HEAD")?, logged("--branches")?);
    let args = ["rev-list", "--ignore-missing", "--stdin"];
    let asks = format!("{here}--not\n--all\n{on_branches}");
    let only = super::GitVcs::run_with_stdin(args, checkout, asks.as_bytes())?;
    only.lines()
        .map(CommitId::parse)
        .collect::<Result<_, _>>()
        .map_err(|e| failed(&args, checkout, format!("{e:#}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vcs::SpelledBy;
    use std::sync::Arc;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = crate::git::git_command_in_test()
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn commit(dir: &Path, file: &str, content: &str, message: &str) -> CommitId {
        std::fs::write(dir.join(file), content).unwrap();
        git(dir, &["add", file]);
        git(dir, &["commit", "-q", "-m", message]);
        CommitId::parse(&git(dir, &["rev-parse", "HEAD"])).unwrap()
    }

    fn repo(root: &Path) -> PathBuf {
        let dir = root.join("repo");
        std::fs::create_dir(&dir).unwrap();
        git(&dir, &["init", "-q", "--initial-branch=main"]);
        dir
    }

    fn store(dir: &Path) -> crate::vcs::Store {
        super::super::handle::open_store(dir).unwrap()
    }

    #[test]
    fn relation_counts_each_side_and_tells_diverged_from_unrelated() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        let base = commit(&dir, "f", "1", "base");
        let one = commit(&dir, "f", "2", "one");
        let two = commit(&dir, "f", "3", "two");
        git(&dir, &["checkout", "-q", "-b", "side", base.as_str()]);
        let side = commit(&dir, "g", "1", "side");
        git(&dir, &["checkout", "-q", "--orphan", "alone"]);
        let alone = commit(&dir, "h", "1", "alone");
        let store = store(&dir);
        let history = store.history();
        assert_eq!(history.relation(&two, &two).unwrap(), Relation::Same);
        assert_eq!(history.relation(&two, &base).unwrap(), Relation::Ahead(2));
        assert_eq!(history.relation(&one, &two).unwrap(), Relation::Behind(1));
        assert_eq!(
            history.relation(&two, &side).unwrap(),
            Relation::Diverged {
                ahead: 2,
                behind: 1
            }
        );
        assert_eq!(history.relation(&two, &alone).unwrap(), Relation::Unrelated);
        assert!(history.is_ancestor(&base, &two).unwrap());
        assert!(!history.is_ancestor(&side, &two).unwrap());
    }

    #[test]
    fn an_id_the_store_lacks_answers_not_in_store_and_is_never_remembered() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        let base = commit(&dir, "f", "1", "base");
        let other = repo(&tmp.path().join("o").tap_mkdir());
        let foreign = commit(&other, "f", "x", "elsewhere");
        let store = store(&dir);
        let history = store.history();
        for _ in 0..2 {
            assert!(matches!(
                history.relation(&base, &foreign),
                Err(VcsError::NotInStore { ref id, .. }) if id == foreign.as_str()
            ));
            assert!(matches!(
                history.file(ContentAt::Commit(&foreign), "f"),
                Err(VcsError::NotInStore { .. })
            ));
        }
        git(&dir, &["fetch", "-q", other.to_str().unwrap(), "main"]);
        assert_eq!(
            history.relation(&foreign, &base).unwrap(),
            Relation::Unrelated
        );
        assert_eq!(
            history.file(ContentAt::Commit(&foreign), "f").unwrap(),
            Some(b"x".to_vec())
        );
    }

    trait MkDir {
        fn tap_mkdir(self) -> Self;
    }

    impl MkDir for PathBuf {
        fn tap_mkdir(self) -> Self {
            std::fs::create_dir_all(&self).unwrap();
            self
        }
    }

    #[test]
    fn a_file_read_names_absence_and_a_directory_is_no_file() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        std::fs::create_dir(dir.join("d")).unwrap();
        std::fs::write(dir.join("d/inner"), "in").unwrap();
        git(&dir, &["add", "d"]);
        let at = commit(&dir, "f", "top\n", "two files");
        let store = store(&dir);
        let history = store.history();
        assert_eq!(
            history.file(ContentAt::Commit(&at), "f").unwrap(),
            Some(b"top\n".to_vec())
        );
        assert_eq!(
            history.file(ContentAt::Commit(&at), "d/inner").unwrap(),
            Some(b"in".to_vec())
        );
        assert_eq!(history.file(ContentAt::Commit(&at), "d").unwrap(), None);
        assert_eq!(
            history.file(ContentAt::Commit(&at), "absent").unwrap(),
            None
        );
        let mut files: Vec<(String, Vec<u8>)> = history
            .files(&at)
            .unwrap()
            .into_iter()
            .map(|f| (f.path, f.content))
            .collect();
        files.sort();
        assert_eq!(
            files,
            [
                ("d/inner".to_owned(), b"in".to_vec()),
                ("f".to_owned(), b"top\n".to_vec())
            ]
        );
    }

    #[test]
    fn files_read_together_answer_each_tree_in_the_order_asked() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        let first = commit(&dir, "f", "one\n", "one");
        let second = commit(&dir, "g", "other\n", "no change to f");
        let third = commit(&dir, "f", "three\n", "three");
        std::fs::remove_file(dir.join("f")).unwrap();
        git(&dir, &["rm", "-q", "--cached", "f"]);
        git(&dir, &["commit", "-q", "-m", "drop f"]);
        let without = CommitId::parse(&git(&dir, &["rev-parse", "HEAD"])).unwrap();
        let store = store(&dir);
        let read = store
            .history()
            .file_in_each(
                &[
                    ContentAt::Commit(&third),
                    ContentAt::Commit(&without),
                    ContentAt::Commit(&first),
                    ContentAt::Commit(&second),
                ],
                "f",
            )
            .unwrap();
        assert_eq!(
            read,
            vec![
                Some(b"three\n".to_vec()),
                None,
                Some(b"one\n".to_vec()),
                Some(b"one\n".to_vec())
            ]
        );
    }

    #[test]
    fn held_names_the_commits_the_store_holds_and_contained_those_a_tip_reaches() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        let base = commit(&dir, "f", "1", "base");
        let one = commit(&dir, "f", "2", "one");
        git(&dir, &["checkout", "-q", "-b", "side", base.as_str()]);
        let side = commit(&dir, "g", "1", "side");
        let foreign = CommitId::parse(&"e".repeat(40)).unwrap();
        let store = store(&dir);
        let history = store.history();
        assert_eq!(
            history
                .held(&[one.clone(), foreign.clone(), side.clone()])
                .unwrap(),
            BTreeSet::from([one.clone(), side.clone()])
        );
        assert_eq!(
            history
                .contained(
                    &[base.clone(), one.clone(), side.clone()],
                    std::slice::from_ref(&one)
                )
                .unwrap(),
            BTreeSet::from([base.clone(), one.clone()])
        );
        assert_eq!(
            history
                .contained(&[one.clone(), side.clone()], std::slice::from_ref(&base))
                .unwrap(),
            BTreeSet::new()
        );
        assert_eq!(history.contained(&[one], &[]).unwrap(), BTreeSet::new());
    }

    #[test]
    fn a_range_lists_parents_annotations_and_the_commit_copied_from() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        let base = commit(&dir, "f", "1", "base");
        git(&dir, &["checkout", "-q", "-b", "side"]);
        let picked = commit(&dir, "g", "1", "picked");
        git(&dir, &["checkout", "-q", "main"]);
        git(&dir, &["cherry-pick", "-x", picked.as_str()]);
        std::fs::write(dir.join("f"), "2").unwrap();
        git(
            &dir,
            &[
                "commit",
                "-q",
                "-am",
                "noted\n\nbody\n\nRwv-Key: one\nRwv-Key: two",
            ],
        );
        let tip = CommitId::parse(&git(&dir, &["rev-parse", "HEAD"])).unwrap();
        let store = store(&dir);
        let listed = store
            .history()
            .commits(&Range::beyond(&tip, &base))
            .unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].id, tip);
        assert_eq!(listed[0].summary, "noted");
        assert_eq!(
            listed[0].annotation_values("rwv-key").collect::<Vec<_>>(),
            ["one", "two"]
        );
        assert_eq!(listed[1].copied_from.as_ref(), Some(&picked));
        assert_eq!(listed[1].parents, std::slice::from_ref(&base));
        let touching = Range {
            to: vec![tip.clone()],
            touching: vec!["f".to_owned()],
            ..Range::default()
        };
        let ids: Vec<CommitId> = store
            .history()
            .commits(&touching)
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, [tip, base]);
    }

    #[test]
    fn a_spelling_two_refs_answer_to_with_different_commits_refuses_naming_both() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        let first = commit(&dir, "f", "1", "first");
        let second = commit(&dir, "f", "2", "second");
        git(&dir, &["tag", "-a", "-m", "t", "v1", first.as_str()]);
        git(&dir, &["tag", "same", second.as_str()]);
        git(&dir, &["branch", "same", second.as_str()]);
        git(&dir, &["branch", "v1", second.as_str()]);
        let checkout = super::super::handle::open(&dir).unwrap();
        assert_eq!(
            checkout.resolve(&Spelled::in_lock("same")).unwrap(),
            Some(second.clone())
        );
        let refused = checkout.resolve(&Spelled::in_lock("v1"));
        let said = refused.as_ref().map_err(ToString::to_string).err();
        match refused.as_ref().map_err(VcsError::why) {
            Err(Some(crate::vcs::Why::Ambiguous { spelled, meanings })) => {
                assert_eq!(spelled.by(), SpelledBy::Lock);
                assert_eq!(meanings.len(), 2, "{meanings:?}");
                let said = said.unwrap();
                assert!(
                    said.contains(&format!("refs/tags/v1 ({})", first.short())),
                    "{said}"
                );
                assert!(
                    said.contains(&format!("refs/heads/v1 ({})", second.short())),
                    "{said}"
                );
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            checkout
                .resolve(&Spelled::by_operator(first.as_str()))
                .unwrap(),
            Some(first.clone())
        );
        assert_eq!(
            checkout
                .resolve(&Spelled::by_operator(&first.as_str()[..10]))
                .unwrap(),
            Some(first)
        );
        assert_eq!(
            checkout.resolve(&Spelled::by_operator("nosuch")).unwrap(),
            None
        );
        assert_eq!(
            checkout.resolve(&Spelled::by_operator("--all")).unwrap(),
            None
        );
    }

    #[test]
    fn a_spelling_relative_to_head_reads_the_checkout_it_is_asked_of() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        let first = commit(&dir, "f", "1", "first");
        let second = commit(&dir, "f", "2", "second");
        let third = commit(&dir, "f", "3", "third");
        let linked = tmp.path().join("linked");
        git(
            &dir,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                linked.to_str().unwrap(),
                second.as_str(),
            ],
        );
        let main = super::super::handle::open(&dir).unwrap();
        let other = super::super::handle::open(&linked).unwrap();
        assert!(Arc::ptr_eq(main.store(), other.store()));
        let back = Spelled::by_operator("HEAD~1");
        assert_eq!(other.resolve(&back).unwrap(), Some(first));
        assert_eq!(main.resolve(&back).unwrap(), Some(second));
        let _ = third;
    }

    #[test]
    fn an_answer_is_remembered_in_a_complete_store_and_not_in_a_shallow_one() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        let base = commit(&dir, "f", "1", "base");
        let tip = commit(&dir, "f", "2", "tip");
        let history = GitHistory::new(&dir, &dir.join(".git"));
        assert_eq!(history.relation(&tip, &base).unwrap(), Relation::Ahead(1));
        assert_eq!(history.relation(&base, &tip).unwrap(), Relation::Behind(1));
        assert_eq!(history.memo.lock().unwrap().relations.len(), 1);
        let shallow = tmp.path().join("shallow");
        git(
            tmp.path(),
            &[
                "clone",
                "-q",
                "--depth=1",
                &format!("file://{}", dir.display()),
                shallow.to_str().unwrap(),
            ],
        );
        let history = GitHistory::new(&shallow, &shallow.join(".git"));
        history
            .file_in_each(&[ContentAt::Commit(&tip)], "f")
            .unwrap();
        assert!(history.memo.lock().unwrap().files.is_empty());
    }

    #[test]
    fn patch_equivalents_pair_each_commit_with_its_twin_and_find_the_squash() {
        let tmp = crate::tempdir().unwrap();
        let dir = repo(tmp.path());
        let base = commit(&dir, "f", "1\n", "base");
        git(&dir, &["checkout", "-q", "-b", "work"]);
        let a = commit(&dir, "a", "a\n", "a");
        let b = commit(&dir, "b", "b\n", "b");
        git(&dir, &["checkout", "-q", "main"]);
        git(&dir, &["cherry-pick", a.as_str()]);
        let twin = CommitId::parse(&git(&dir, &["rev-parse", "HEAD"])).unwrap();
        git(&dir, &["checkout", "-q", "-b", "squashed", base.as_str()]);
        git(&dir, &["merge", "-q", "--squash", "work"]);
        git(&dir, &["commit", "-q", "-m", "squash"]);
        let squash = CommitId::parse(&git(&dir, &["rev-parse", "HEAD"])).unwrap();
        let main = CommitId::parse(&git(&dir, &["rev-parse", "main"])).unwrap();
        git(&dir, &["checkout", "-q", "main"]);
        git(&dir, &["merge", "-q", "--no-edit", "squashed"]);
        let onto = CommitId::parse(&git(&dir, &["rev-parse", "HEAD"])).unwrap();
        let store = store(&dir);
        let found = store
            .history()
            .patch_equivalents(&[b.clone(), a.clone()], &Range::beyond(&onto, &base))
            .unwrap();
        assert_eq!(found.matched, [(a, twin)]);
        assert_eq!(found.unmatched, [b]);
        assert_eq!(found.combined, Some(squash));
        let _ = main;
    }
}
