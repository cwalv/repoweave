//! The commit a member verb makes for its own change: the entry it edited,
//! the pin it moved, and rwv's part of the files its regeneration rewrote, with
//! every other uncommitted edit to the project repo left where it stands.

use crate::integration::SurfacedSource;
use crate::manifest::{LockFile, Manifest, Project, ProjectName};
use crate::path_spelling::{native_relative, shell_word};
use crate::vcs::{project_vcs, Action, EditKind, Recorded, Staging, Vcs};
use crate::whose::change::CheckoutAt;
use crate::whose::facts::Digest;
use crate::whose::parts::ProjectFiles;
use crate::whose::tools;
use crate::workspace::WorkspaceSession;
use anyhow::Context;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// One verb's change to the project repo.
pub(crate) struct MemberCommit<'a> {
    pub(crate) project: &'a ProjectName,
    pub(crate) root: &'a Path,
    pub(crate) project_dir: &'a Path,
    /// `None` where it takes the pins alone.
    pub(crate) edit_manifest: Option<&'a dyn Fn(&mut Manifest)>,
    pub(crate) edit_lock: Option<&'a dyn Fn(&mut LockFile)>,
    /// The files of the person's own that this change surfaces.
    pub(crate) surfaced: &'a [String],
    /// What [`crate::activate::Activated::made`] names, where the tools ran.
    pub(crate) made: Option<&'a BTreeSet<String>>,
    pub(crate) message: &'a str,
    pub(crate) naming: crate::repin::Naming,
}

/// What a commit would leave out, judged before the verb writes anything.
pub(crate) fn judge(views: &crate::views::Views, project_dir: &Path) -> anyhow::Result<()> {
    let vcs = project_vcs();
    if !views.handle(vcs.as_ref(), project_dir).is_ok() {
        return Err(crate::untokened!(
            Owed,
            "{} is not a repository, so there is nowhere to commit the change",
            project_dir.display()
        ));
    }
    Ok(())
}

pub(crate) fn committed_manifest(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
) -> anyhow::Result<Option<Manifest>> {
    let Ok(head) = views.head(vcs, project_dir) else {
        return Ok(None);
    };
    let Some(text) = committed_text(vcs, views, project_dir) else {
        return Ok(None);
    };
    Manifest::at_commit(&text, project_dir, head.id())
        .map(Some)
        .with_context(|| format!("the committed {} does not parse", Manifest::FILE_NAME))
}

pub(crate) fn committed_text(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
) -> Option<String> {
    let head = views.head(vcs, project_dir).ok()?;
    views
        .store_handle(vcs, project_dir)
        .ok()?
        .history()
        .text(head.id(), Manifest::FILE_NAME)
        .ok()?
}

pub(crate) fn committed_lock(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
) -> anyhow::Result<Option<LockFile>> {
    let Ok(head) = views.head(vcs, project_dir) else {
        return Ok(None);
    };
    let text = views
        .store_handle(vcs, project_dir)
        .ok()
        .and_then(|store| store.history().text(head.id(), LockFile::FILE_NAME).ok())
        .flatten();
    crate::lock::lock_held(text.as_deref(), project_dir, crate::lock::LockSite::Head)
}

fn lock_bytes(lock: &LockFile) -> anyhow::Result<Vec<u8>> {
    let mut json = serde_json::to_string_pretty(lock).context("failed to serialize lock file")?;
    json.push('\n');
    Ok(json.into_bytes())
}

/// A file on its way into a commit of rwv's.
pub(crate) struct Taken {
    pub(crate) path: String,
    /// As it was marked for the next commit before.
    pub(crate) marked: Option<Vec<u8>>,
    goes_in: GoesIn,
    /// What a person had marked, for the commit after this one: a text, or that
    /// the file goes.
    stays_marked: Option<Option<Vec<u8>>>,
}

enum GoesIn {
    /// The file as it stands.
    TheFile,
    Text(Vec<u8>),
    ItsRemoval,
}

impl Taken {
    pub(crate) fn the_file(vcs: &dyn Vcs, at: &CheckoutAt, path: &str) -> anyhow::Result<Self> {
        Ok(Self {
            path: path.to_owned(),
            marked: vcs.untouched().recorded(at, path, None)?.next,
            goes_in: GoesIn::TheFile,
            stays_marked: None,
        })
    }

    /// The file as it stands, where the VCS is told not to look at it and it
    /// differs: taking it in as a file does nothing.
    pub(crate) fn hidden(
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        at: &CheckoutAt,
        path: &str,
    ) -> anyhow::Result<Option<Self>> {
        let seen = views.checkout(vcs, &at.0)?;
        let mut hidden = seen.edits.iter();
        if !hidden.any(|edit| edit.path == path && matches!(edit.kind, EditKind::NotCompared(_))) {
            return Ok(None);
        }
        let was = vcs.untouched().recorded(at, path, None)?;
        let Ok(stands) = std::fs::read_to_string(at.0.join(native_relative(path))) else {
            return Ok(None);
        };
        let is_as_committed =
            was.committed.as_deref().map(Digest::of) == Some(Digest::of(stands.as_bytes()));
        let has_crlf = |text: &Vec<u8>| text.contains(&b'\r');
        let text = match was.committed.as_ref().is_some_and(has_crlf) {
            true => stands,
            false => stands.replace("\r\n", "\n"),
        };
        Ok((!is_as_committed).then(|| Self::text(path, was, Some(text.into_bytes()), None)))
    }

    /// `text` goes in, and where a person had marked another one than the
    /// commit before has, that stays marked as `marked_then`.
    fn text(
        path: &str,
        was: Recorded,
        text: Option<Vec<u8>>,
        marked_then: Option<Vec<u8>>,
    ) -> Self {
        let is_theirs = was.next != was.committed && marked_then != text;
        Self {
            path: path.to_owned(),
            marked: was.next,
            goes_in: text.map_or(GoesIn::ItsRemoval, GoesIn::Text),
            stays_marked: is_theirs.then_some(marked_then),
        }
    }
}

/// The part of each file that is rwv's, as the manifest `files` comes to asks
/// for it, for the commit; a person's stays where it was.
pub(crate) fn own_parts(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    files: &ProjectFiles<'_>,
) -> anyhow::Result<Vec<Taken>> {
    let shown = shown(vcs, views, dir)?;
    let authored = files.authored().into_iter();
    let own = authored.filter(|(_, source)| *source == SurfacedSource::WrittenAtSource);
    let mut recorded = BTreeMap::new();
    for (path, _) in own {
        let was = vcs.untouched().recorded(files.at(), &path, None)?;
        if was.committed.is_some() || shown(&path) {
            recorded.insert(path, was);
        }
    }
    let texts = |of: fn(&Recorded) -> &Option<Vec<u8>>| {
        let texts = recorded.iter();
        texts
            .map(|(path, was)| (path.clone(), of(was).clone()))
            .collect()
    };
    let committed = files.written_into(&texts(|was| &was.committed))?;
    let mut marked = files.written_into(&texts(|was| &was.next))?;
    let mut taken = Vec::new();
    for (path, was) in recorded {
        let marked = marked.remove(&path).flatten();
        let marked = marked.filter(|_| was.next.is_some());
        let text = committed[&path].clone();
        if !files.is_same_part(&path, was.committed.as_deref(), text.as_deref())? {
            taken.push(Taken::text(&path, was, text, marked));
        }
    }
    Ok(taken)
}

/// Whether the VCS says anything of a path: one it is told to ignore it
/// doesn't.
fn shown(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
) -> anyhow::Result<impl Fn(&str) -> bool> {
    let paths = views
        .checkout(vcs, dir)
        .map(|view| view.reported_paths())
        .context("failed to read project repo status")?;
    Ok(move |path: &str| {
        paths.iter().any(|shown| {
            shown == path || (shown.ends_with('/') && path.starts_with(shown.as_str()))
        })
    })
}

/// Commit `taken` alone. Whatever else is marked for the next commit stays so,
/// and where no commit is made all of it does.
pub(crate) fn commit_taken(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    taken: &[Taken],
    message: &str,
    lock: Option<&LockFile>,
    naming: &crate::repin::Naming,
) -> anyhow::Result<bool> {
    let mark = |path: &str, text: Option<&[u8]>| {
        let staging = match text {
            Some(bytes) => Staging::Content {
                path: Path::new(path),
                bytes,
            },
            None => Staging::Untrack(&[path]),
        };
        views
            .stage(vcs, dir, staging)
            .with_context(|| format!("failed to mark {path} for the commit"))
    };
    let paths: Vec<&str> = taken.iter().map(|taken| taken.path.as_str()).collect();
    let commit = || {
        for Taken { path, goes_in, .. } in taken {
            match goes_in {
                GoesIn::TheFile => views.stage(vcs, dir, Staging::Add(&[path]))?,
                GoesIn::Text(text) => mark(path, Some(text))?,
                GoesIn::ItsRemoval => mark(path, None)?,
            }
        }
        crate::repin::commit(vcs, views, dir, &paths, message, lock, naming)
    };
    let refused = match commit() {
        Ok(committed) => {
            for taken in taken {
                if let Some(text) = &taken.stays_marked {
                    mark(&taken.path, text.as_deref())?;
                }
            }
            if committed {
                eprintln!("Committed {}", paths.join(", "));
            }
            return Ok(committed);
        }
        Err(refused) => refused.context("failed to commit the change"),
    };
    let mut back = taken.iter();
    match back.try_for_each(|taken| mark(&taken.path, taken.marked.as_deref())) {
        Ok(()) => Err(refused),
        Err(e) => Err(refused.context(format!(
            "{} left marked for commit: putting back what was marked before failed ({e:#})",
            paths.join(", ")
        ))),
    }
}

/// Commit the change: HEAD's `rwv.toml` and `rwv.lock` with the edits applied,
/// and rwv's part of each file the integrations write, as that `rwv.toml` asks
/// for it. What a person changed in any of them stays, and is named. Returns
/// whether a commit was made.
pub(crate) fn commit(
    views: &crate::views::Views,
    change: &MemberCommit<'_>,
) -> anyhow::Result<bool> {
    let vcs = project_vcs();
    let vcs = vcs.as_ref();
    let dir = change.project_dir;
    views.wrote_files(dir);
    let at = CheckoutAt(dir.to_path_buf());
    let on_disk = Project::from_dir_skip_lock(dir, change.project.clone())
        .with_context(|| format!("failed to load project '{}'", change.project))?
        .manifest;
    let mut taken = Vec::new();
    let mut unread = Vec::new();
    let mut whole = |path, was, text: Vec<u8>, marked: Option<anyhow::Result<Vec<u8>>>| {
        let marked = marked.map(|read| {
            read.unwrap_or_else(|_| {
                unread.push(path);
                text.clone()
            })
        });
        Taken::text(path, was, Some(text), marked)
    };

    let was = vcs.untouched().recorded(&at, Manifest::FILE_NAME, None)?;
    let base = match &was.committed {
        Some(text) => text.clone(),
        None => std::fs::read(dir.join(Manifest::FILE_NAME)).with_context(|| {
            format!("failed to read {}", dir.join(Manifest::FILE_NAME).display())
        })?,
    };
    let edited = |text: &[u8]| {
        let text = std::str::from_utf8(text).context("it is no text")?;
        let edit = change.edit_manifest.unwrap_or(&|_| {});
        Manifest::edit_text(text, edit).map(|(text, manifest)| (text.into_bytes(), manifest))
    };
    let (text, manifest) = edited(&base)
        .with_context(|| format!("the committed {} does not parse", Manifest::FILE_NAME))?;
    if change.edit_manifest.is_some() || was.committed.is_none() {
        let marked = was.next.as_deref().map(|text| Ok(edited(text)?.0));
        taken.push(whole(Manifest::FILE_NAME, was, text, marked));
    }

    let mut lock = None;
    let mut old_locks = OldLocks::default();
    if let Some(edit_lock) = change.edit_lock {
        let edited = |mut lock: LockFile| {
            edit_lock(&mut lock);
            Ok::<_, anyhow::Error>((lock_bytes(&lock)?, lock))
        };
        let was = vcs.untouched().recorded(&at, LockFile::FILE_NAME, None)?;
        let base = match committed_lock(vcs, views, dir) {
            // A pin set over a lock that doesn't read is how one comes back.
            Err(_) if change.edit_manifest.is_none() => None,
            read => read?,
        };
        let base = base.unwrap_or(LockFile {
            repositories: Default::default(),
        });
        let (text, now) = edited(base)?;
        let marked = was.next.as_deref().map(|text| {
            let text = std::str::from_utf8(text).context("it is no text")?;
            Ok(edited(LockFile::from_json_str(text)?)?.0)
        });
        taken.push(whole(LockFile::FILE_NAME, was, text, marked));
        lock = Some(now);
    }
    let label = crate::workspace::project_rel_path(change.project);
    crate::lock::keep_marked(vcs, views, label, dir, &unread)?;

    if change.edit_manifest.is_some() {
        let session = WorkspaceSession::new(change.root);
        let before = committed_manifest(vcs, views, dir)?;
        let before = before.as_ref().unwrap_or(&manifest);
        let files = ProjectFiles::new(vcs, &session, change.project, before, &manifest);
        let own = own_parts(vcs, views, dir, &files)?;
        let made = change.made.cloned().unwrap_or_default();
        let (made, old) = of_tools(vcs, views, change.root, &files, &own, &made)?;
        taken.extend(made);
        old_locks = old;
        if manifest.declares_same(&on_disk) {
            let (shown, by_tools) = (shown(vcs, views, dir)?, files.by_tools());
            let beside = change.surfaced.iter().filter(|path| {
                shown(path)
                    && !by_tools.contains_key(*path)
                    && own.iter().all(|own| own.path != **path)
            });
            for path in beside {
                taken.push(Taken::the_file(vcs, files.at(), path)?);
            }
        }
        taken.extend(own);
    }

    let committed = commit_taken(
        vcs,
        views,
        dir,
        &taken,
        change.message,
        lock.as_ref(),
        &change.naming,
    )?;
    old_locks.report(vcs, change.root, dir);
    report_left(vcs, views, change.root, change.project, &on_disk)?;
    Ok(committed)
}

/// The files the tools `made` in this run, as they stand, where they were made
/// from rwv's part as this commit has it: with `own`, or as it was committed.
/// Beside them the committed ones that are older than the new part they are made
/// from.
pub(crate) fn of_tools(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    root: &Path,
    files: &ProjectFiles<'_>,
    own: &[Taken],
    made: &BTreeSet<String>,
) -> anyhow::Result<(Vec<Taken>, OldLocks)> {
    let dir = &files.at().0;
    let shown = shown(vcs, views, dir)?;
    let go_in = tools::of_tools(vcs, files, root, &|path| made.contains(path))?.go_in;
    let (mut taken, mut old) = (Vec::new(), OldLocks::default());
    for (path, integration) in files.by_tools() {
        let (mut goes_in, mut edited) = (go_in.contains(&path), Vec::new());
        let mut new = Vec::new();
        for shared in files.shared_by(integration) {
            let own = own.iter().find(|own| own.path == shared);
            new.extend(own.map(|_| shared));
            let committed = match own {
                Some(Taken {
                    goes_in: GoesIn::Text(text),
                    ..
                }) => Some(text.clone()),
                Some(_) => None,
                None => {
                    vcs.untouched()
                        .recorded(files.at(), shared, None)?
                        .committed
                }
            };
            let stands = std::fs::read(dir.join(native_relative(shared))).ok();
            let [committed, stands] = [committed.as_deref(), stands.as_deref()];
            goes_in &= files.is_same_part(shared, committed, stands)?;
            if committed.map(Digest::of) != stands.map(Digest::of) {
                edited.push(shared);
            }
        }
        let is_new = goes_in && made.contains(&path);
        if !is_new {
            old.add(vcs, files, (&path, integration), new)?;
        }
        if !goes_in || !shown(&path) {
            continue;
        }
        if !edited.is_empty() && dir.join(native_relative(&path)).exists() {
            let edited = edited.join(", ");
            eprintln!("{path} goes in as made with your uncommitted edit of {edited}");
        }
        taken.push(Taken::the_file(vcs, files.at(), &path)?);
    }
    old.ask_whose(vcs, files, root)?;
    Ok((taken, old))
}

/// The committed lock files that a commit with rwv's part of each file in `new`
/// leaves older than that, where no tool runs.
pub(crate) fn old_locks(
    vcs: &dyn Vcs,
    files: &ProjectFiles<'_>,
    root: &Path,
    new: &BTreeSet<&str>,
) -> anyhow::Result<OldLocks> {
    let mut old = OldLocks::default();
    for (path, integration) in files.by_tools() {
        let shared = files.shared_by(integration);
        let beside = shared.filter(|shared| new.contains(shared)).collect();
        old.add(vcs, files, (&path, integration), beside)?;
    }
    old.ask_whose(vcs, files, root)?;
    Ok(old)
}

/// The committed lock files that are older than rwv's part beside them.
#[derive(Debug, Default)]
pub(crate) struct OldLocks {
    beside: BTreeSet<String>,
    to_make: Vec<String>,
    /// Each with the setting that keeps its tool from it, and whose that is.
    kept: Vec<(String, &'static str, String)>,
    changed: BTreeSet<String>,
}

impl OldLocks {
    /// The lock at `path`, where it is committed and the part in each file of
    /// `beside`, from which `integration` has it made, is new.
    fn add(
        &mut self,
        vcs: &dyn Vcs,
        files: &ProjectFiles<'_>,
        (path, integration): (&str, &str),
        beside: Vec<&str>,
    ) -> anyhow::Result<()> {
        if beside.is_empty() || !files.is_on(integration) {
            return Ok(());
        }
        let was = vcs.untouched().recorded(files.at(), path, None)?;
        if was.committed.is_none() {
            return Ok(());
        }
        self.beside.extend(beside.into_iter().map(str::to_owned));
        match files.keeps_tool_from_lock(integration) {
            Some(setting) => {
                let kept = (path.to_owned(), setting, integration.to_owned());
                self.kept.push(kept);
            }
            None => self.to_make.push(path.to_owned()),
        }
        Ok(())
    }

    fn ask_whose(
        &mut self,
        vcs: &dyn Vcs,
        files: &ProjectFiles<'_>,
        root: &Path,
    ) -> anyhow::Result<()> {
        if !self.to_make.is_empty() {
            self.changed = tools::of_tools(vcs, files, root, &|_| true)?.held;
        }
        Ok(())
    }

    /// Once the commit stands.
    pub(crate) fn report(&self, vcs: &dyn Vcs, root: &Path, dir: &Path) {
        let kept = self.kept.iter().map(|(path, ..)| path);
        let old: Vec<&str> = self
            .to_make
            .iter()
            .chain(kept)
            .map(String::as_str)
            .collect();
        if old.is_empty() {
            return;
        }
        let beside: Vec<&str> = self.beside.iter().map(String::as_str).collect();
        eprintln!(
            "the commit has rwv's new part of {} beside an older {}: a build that takes the lock \
             as it is committed, as with `--locked` or `npm ci`, can fail",
            beside.join(", "),
            old.join(", ")
        );
        for (path, setting, integration) in &self.kept {
            eprintln!(
                "  `{setting}` in `[integrations.{integration}]` keeps rwv from making a new {path}"
            );
        }
        if self.to_make.is_empty() {
            return;
        }
        let materialize = crate::workspace::rwv_line(root, "materialize");
        let paths = self.to_make.join(", ");
        let words = self.to_make.iter().map(|path| shell_word(path));
        let words = words.collect::<Vec<_>>().join(" ");
        let commit = Action::CommitPaths(&["<paths>"]);
        let commit = crate::vcs::spelled_in(vcs, commit, dir)
            .replace("<message>", &shell_word(&paths))
            .replace("<paths>", &words);
        eprintln!("  to make a new {paths} and commit it:\n    {materialize}\n    {commit}");
        if !self.changed.is_empty() {
            let changed: Vec<&str> = self.changed.iter().map(String::as_str).collect();
            eprintln!(
                "  {} holds a change that rwv can't call its own, which goes in with it",
                changed.join(", ")
            );
        }
    }
}

/// Name what stays uncommitted, but for rwv's own part of a file where nothing
/// else in it differs: it goes by the `rwv.toml` on disk, and with that.
pub(crate) fn report_left(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    root: &Path,
    project: &ProjectName,
    on_disk: &Manifest,
) -> anyhow::Result<()> {
    let dir = crate::workspace::project_dir(root, project);
    let session = WorkspaceSession::new(root);
    let files = ProjectFiles::new(vcs, &session, project, on_disk, on_disk);
    let rwvs_alone = || -> anyhow::Result<BTreeSet<String>> {
        let shown = shown(vcs, views, &dir)?;
        let mut committed = BTreeMap::new();
        for path in files.authored().into_keys().filter(|path| shown(path)) {
            let was = vcs.untouched().recorded(files.at(), &path, None)?;
            committed.insert(path, was.committed);
        }
        let mut written = files.written_into(&committed)?;
        written.retain(|path, text| {
            let stands = std::fs::read(dir.join(native_relative(path))).ok();
            let digest = |text: &Option<Vec<u8>>| text.as_deref().map(Digest::of);
            digest(text) == digest(&stands)
        });
        Ok(written.into_keys().collect())
    };
    let rwvs_alone = rwvs_alone().unwrap_or_default();
    crate::lock::report_left_edits(vcs, views, project, &dir, &rwvs_alone)
}
