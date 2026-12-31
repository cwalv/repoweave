//! `rwv lock`: what is checked out as the pins of `rwv.lock`, and where it
//! commits, `rwv.toml` as the file has it, with rwv's parts of the other files.

use super::authored::brought;
use super::checkout::{InEach, ProjectAt, Texts, Turn};
use super::lock::Written as LockWritten;
use super::{Beside, Comes, Look, Project, Projects, Step, Turning};
use crate::alignment::planned::Came;
use crate::diagnosis::Report;
use crate::entry_report::{between, entries_of, MemberChange};
use crate::integration_runner::missing_active_members;
use crate::lock::{build_commit_message, CommitMessage, Judging, PinLeft, Relocking, ToRelock};
use crate::manifest::{History, LockFile, Manifest, RepoPath};
use crate::member_branch::{BranchEntry, Creation, Follows, Loaded};
use crate::member_files::InOneLook;
use crate::path_spelling::shell_word;
use crate::plan::snapshot::Snapshot;
use crate::plan::{Commit, Draft};
use crate::set_history::{change_line, HistoryKey};
use crate::tree_path::TreePath;
use crate::vcs::{vcs_for, Operation};
use crate::views::Views;
use crate::whose::change::PathAt;
use crate::whose::parts::ProjectFiles;
use crate::whose::pins::Whose;
use crate::whose::{Kept, Persons};
use crate::workspace::{WorkspaceContext, WorkspaceSession};
use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;

/// What a look at the members and the project came to.
struct Locked {
    look: Look<'static>,
    views: Rc<Views>,
    judging: Judging,
    writes_lock: bool,
    told: Vec<String>,
    follow: Option<Rebranched>,
}

/// The members whose branch somebody changed in `rwv.toml`, onto it.
struct Rebranched {
    loaded: Loaded,
    each: Vec<Follows>,
    /// Those whose pin is on the branch then, refused ones too.
    moves_pins: Vec<RepoPath>,
    refusals: Report,
}

impl Rebranched {
    fn judged(
        views: &Views,
        ctx: &WorkspaceContext,
        verb: &'static str,
        loaded: Loaded,
        changes: &[&MemberChange],
    ) -> anyhow::Result<Self> {
        let (mut each, mut moves_pins) = (Vec::new(), Vec::new());
        let mut refusals = Report::default();
        for change in changes {
            let request = BranchEntry {
                member: change.path.clone(),
                branch: change.now.branch.local_counterpart().as_str().to_owned(),
                rev: None,
                creation: Creation::Existing,
            };
            let of = (&request, None);
            let follows = Follows::judged(views, ctx, &loaded, verb, of, &mut refusals)?;
            if follows.as_ref().is_none_or(|it| it.step.pin.is_some()) {
                moves_pins.push(change.path.clone());
            }
            each.extend(follows);
        }
        Ok(Self {
            loaded,
            each,
            moves_pins,
            refusals,
        })
    }

    /// Have the lock pin each on its branch. A pin that somebody set by name stays
    /// where the branch has it, and is moved by nobody but who names the member.
    fn takes_the_pins(
        &mut self,
        views: &Views,
        verb: &str,
        judging: &mut Judging,
    ) -> anyhow::Result<()> {
        if let Err(why) = std::mem::take(&mut self.refusals).into_result() {
            crate::member_url::merge_refusal(&mut judging.refusals, why)?;
        }
        for follows in &self.each {
            let step = &follows.step;
            let Some(pin) = &step.pin else { continue };
            let member = &step.member;
            let whose = judging.whose.get(member);
            let is_named = whose.is_some_and(|whose| *whose != Whose::Rwvs);
            let was = step.was_pin.as_ref().filter(|was| is_named && *was != pin);
            if let Some(was) = was.filter(|_| follows.has_the_old_pin(views)) {
                judging.leaves(member, was.id(), pin.id());
                self.moves_pins.retain(|moves| moves != member);
                continue;
            }
            if was.is_some() {
                let now = step.branch.local_counterpart();
                let line = format!(
                    "rwv member set-branch {} {}",
                    shell_word(member.as_str()),
                    shell_word(now.as_str())
                );
                judging.lacks(format!(
                    "{member}: rwv.toml was changed by hand to branch `{now}`, and `rwv {verb}` \
                     doesn't move this member's pin there, for it isn't one that rwv set. This \
                     moves both:\n    {}",
                    crate::workspace::spelled_here(line)
                ));
                continue;
            }
            judging.records(member, pin.clone());
        }
        Ok(())
    }

    fn leads(
        &self,
        views: &Views,
        (asking, draft): (&Snapshot<'_>, &mut Draft<Commit>),
    ) -> anyhow::Result<Came> {
        let mut came = Came::default();
        for follows in &self.each {
            follows.leads(views, (asking, draft), &self.loaded, &mut came)?;
        }
        Ok(came)
    }

    fn tell(&self, views: &Views, verb: &str) -> anyhow::Result<()> {
        let moves = |follows: &&Follows| self.moves_pins.contains(&follows.step.member);
        let mut each = self.each.iter().filter(moves);
        each.try_for_each(|follows| follows.tell_pin(views, verb))
    }
}

/// Pin each member that `relocking` selects where its checkout stands, and
/// `commit` that where asked, whole or not at all. The pins that were left as
/// they were are given back.
pub(crate) fn lock(
    ctx: &WorkspaceContext,
    relocking: &Relocking<'_>,
    commit: Option<&CommitMessage>,
) -> anyhow::Result<Vec<PinLeft>> {
    let projects = Projects::of(&[ctx], crate::git::kept_texts())?;
    let project = projects.last();
    let args = typed(relocking, commit);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let is_cut_short = Cell::new(false);
    let write = || {
        projects.writes_what(("lock", &args), None, &|asking, draft| {
            let (views, dir) = (Rc::new(Views::new()), &project.at.0);
            let seen = views.checkout(project.vcs.as_ref(), dir)?;
            if commit.is_some() && seen.interrupted.is_some() {
                is_cut_short.set(true);
                crate::vcs::refuse_interrupted(dir, (*seen).clone())?;
            }
            let project_at = project.open(asking, views, commit.is_some())?;
            project.locked(&project_at, asking, draft, relocking, commit)
        })
    };
    let mut written: anyhow::Result<super::Written<Locked>> = write();
    if is_cut_short.get() {
        Views::new().finish_own_in(project.vcs.as_ref(), &project.at.0, Operation::Commit)?;
        written = write();
    }
    let mut written = written?;
    let look = std::slice::from_mut(&mut written.came.look);
    super::tell_left_by_the_plan(written.ended.as_ref(), &look[0].came);
    projects.settle(relocking.verb, look, written.ended.as_ref());
    let commits = commit.is_some();
    Ok(written.came.tell(project, relocking.verb, commits))
}

/// The arguments as they were typed.
fn typed(relocking: &Relocking<'_>, commit: Option<&CommitMessage>) -> Vec<String> {
    let mut args = Vec::new();
    args.extend(relocking.dirty.then(|| "--dirty".to_owned()));
    let flags = relocking.acting.typed();
    args.extend(flags.flat_map(|(flag, value)| [flag.to_owned(), value.to_owned()]));
    args.extend(commit.map(|_| "--commit".to_owned()));
    if let Some(CommitMessage::Given(message)) = commit {
        args.extend(["-m".to_owned(), message.clone()]);
    }
    args
}

/// What `rwv.toml` says that the committed one doesn't.
struct Changes {
    entries: Vec<MemberChange>,
    added: Vec<RepoPath>,
    removed: Vec<RepoPath>,
    history: Option<[Option<History>; 2]>,
    other_tables: bool,
}

impl Changes {
    fn between(was: &Manifest, now: &Manifest) -> Option<Self> {
        let only_in = |one: &Manifest, other: &Manifest| {
            let paths = one.iter_repo_paths();
            let only = paths.filter(|path| !other.contains_repo(path));
            only.cloned().collect::<Vec<_>>()
        };
        let history = [was.history, now.history];
        let changes = Self {
            entries: between(&entries_of(was), &entries_of(now)),
            added: only_in(now, was),
            removed: only_in(was, now),
            history: (history[0] != history[1]).then_some(history),
            other_tables: other_tables(was) != other_tables(now),
        };
        let is_none = changes.entries.is_empty()
            && changes.added.is_empty()
            && changes.removed.is_empty()
            && changes.history.is_none()
            && !changes.other_tables;
        (!is_none).then_some(changes)
    }

    fn of<'a>(&'a self, field: &'a str) -> impl Iterator<Item = &'a MemberChange> {
        self.entries.iter().filter(move |it| it.changed(field))
    }

    fn told(&self, verb: &str, project: &Project<'_>) -> Vec<String> {
        let mut told = Vec::new();
        if let Some([was, now]) = self.history {
            let key = HistoryKey::TopLevel(project.name.clone());
            let line = change_line(verb, &key, was, now);
            told.push(format!("{line}, committed as the file has it"));
        }
        for change in &self.entries {
            told.extend(change.fields.iter().map(|field| {
                format!(
                    "rwv {verb}: {}: {} {} -> {}, committed as the file has it",
                    change.path, field.name, field.was, field.now
                )
            }));
        }
        let added = self.added.iter();
        told.extend(added.map(|path| {
            format!("rwv {verb}: {path}: a member added by hand, committed with its first pin")
        }));
        let removed = self.removed.iter();
        told.extend(removed.map(|path| {
            format!("rwv {verb}: {path}: a member removed by hand; its checkout is kept")
        }));
        told.extend(self.other_tables.then(|| {
            format!(
                "rwv {verb}: the other tables of rwv.toml changed, committed as they stand with \
                 the files regenerated from them"
            )
        }));
        told
    }
}

/// What the file says besides its members' declared entries and `history`:
/// every other table, and the keys `ignore-if-unknown` names in a member's
/// entry, which a member's own change does not carry.
fn other_tables(manifest: &Manifest) -> toml::Table {
    let declared = manifest.declared().unwrap_or_default();
    let mut whole = manifest.whole().unwrap_or_default();
    whole.remove("history");
    if let (Some(toml::Value::Table(members)), Some(toml::Value::Table(declared))) =
        (whole.get_mut("repositories"), declared.get("repositories"))
    {
        for (member, entry) in members.iter_mut() {
            if let (toml::Value::Table(entry), Some(toml::Value::Table(declared))) =
                (entry, declared.get(member))
            {
                entry.retain(|key, _| !declared.contains_key(key));
            }
        }
        members.retain(|_, entry| entry.as_table().is_some_and(|entry| !entry.is_empty()));
    }
    whole
}

impl Project<'_> {
    fn locked(
        &self,
        at: &ProjectAt<'_>,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        relocking: &Relocking<'_>,
        commit: Option<&CommitMessage>,
    ) -> anyhow::Result<Locked> {
        let (vcs, views, dir) = (self.vcs.as_ref(), &*at.views, &self.at.0);
        crate::branch::require_record(views, self.ctx)?;
        let listed = at.listed(asking, commit.is_some())?;
        let manifest = &listed.declared.file;
        let (was, lock_alone) = (listed.declared.committed.as_ref(), commit.is_none());
        let changes = was.and_then(|was| Changes::between(was, manifest));
        let lock_from = listed.lock_texts()?;
        let old = listed.lock()?;
        let committed = lock_from.committed.as_deref();
        let committed = committed.and_then(|text| {
            let text = std::str::from_utf8(text).ok()?;
            LockFile::from_json_str(text).ok()
        });

        // A lock that commits nothing carries the branches alone.
        let before = listed.from.committed.as_deref().filter(|_| lock_alone);
        let before = before.and_then(|text| std::str::from_utf8(text).ok());
        let before = before.and_then(Manifest::reads_at_commit);
        let entries = before.map(|before| between(&entries_of(&before), &entries_of(manifest)));
        let entries = changes
            .iter()
            .flat_map(|it| &it.entries)
            .chain(entries.iter().flatten());
        let switched = entries.filter(|it| it.changed("branch"));
        let switched: Vec<&MemberChange> = switched.collect();
        let mut follow = match switched.is_empty() {
            true => None,
            false => {
                let loaded = Loaded::of(views, self.ctx, manifest.clone(), old.clone())?;
                Some(Rebranched::judged(
                    views,
                    self.ctx,
                    relocking.verb,
                    loaded,
                    &switched,
                )?)
            }
        };
        let switched = follow.iter().flat_map(|it| &it.moves_pins).cloned();
        let switched: BTreeSet<RepoPath> = switched.collect();
        let relocking = Relocking {
            skipping: Some(&switched),
            ..*relocking
        };
        let to_relock = ToRelock {
            project: &self.name,
            manifest,
            old: old.clone(),
            committed: committed.clone(),
            commits: commit.is_some(),
            added: changes.as_ref().map_or(&[], |changes| &changes.added),
        };
        let mut judging = crate::lock::judged(views, self.ctx, &relocking, to_relock)?;
        let mut told = Vec::new();
        if let Some(changes) = &changes {
            let more = self.carried(
                draft,
                views,
                relocking.verb,
                changes,
                manifest,
                &mut judging,
            );
            told = changes.told(relocking.verb, self);
            told.extend(more?);
        }
        if let Some(follow) = &mut follow {
            follow.takes_the_pins(views, relocking.verb, &mut judging)?;
        }
        judging.settled()?;
        let came = match &follow {
            Some(follow) => Some(follow.leads(views, (asking, draft))?),
            None => None,
        };
        let shared = crate::member_split_branch::told(
            views,
            self.ctx,
            &judging.aligner,
            (manifest, committed.as_ref().or(old.as_ref())),
            relocking.acting,
            commit.is_some(),
        );
        told.splice(0..0, shared);

        let then = judging.lock(manifest);
        let mut edits = at.seen.edits.iter();
        let is_edited = edits.any(|edit| edit.path == LockFile::FILE_NAME);
        let file = lock_text(lock_from.file.as_deref(), is_edited, &then)?;
        let written = (lock_from.file.as_ref() != Some(&file)).then(|| LockWritten {
            text: file.clone(),
            then: then.clone(),
            was: old,
            committed: committed.clone(),
        });
        let writes_lock = written.is_some();
        let mut beside = Beside::default();
        let (mut message, mut notes) = (String::new(), Vec::new());
        match commit {
            None => {
                let mut to = lock_from.clone();
                to.file = Some(file);
                let turn = Turn::new(LockFile::FILE_NAME.to_owned(), lock_from, to);
                beside.authored.turns.push(turn);
                if let Some(written) = &written {
                    at.notes_lock_alone(asking, draft, written)?;
                }
            }
            Some(commit) => {
                let lock = at.goes_whole(LockFile::FILE_NAME, lock_from, file)?;
                let from = listed.from.clone();
                let toml = at.goes_whole(Manifest::FILE_NAME, from, listed.file().clone())?;
                told.extend(at.keeps_marked_alone(draft, [&lock, &toml])?);
                beside = match &changes {
                    Some(_) => {
                        let was = was.expect("they are changes to it");
                        let session = &WorkspaceSession::new(at.root);
                        let manifests = [was, manifest, manifest];
                        at.beside(asking, draft, session, manifests, &Step::Alone, written)?
                    }
                    None => at.brought_along(asking, draft, manifest, written)?,
                };
                let own = beside.authored.turns.iter().filter(|_| changes.is_none());
                let mut records: Vec<&str> = [&toml]
                    .into_iter()
                    .chain(own)
                    .filter(|turn| turn.from.committed != turn.to.committed)
                    .map(|turn| turn.path.as_str())
                    .collect();
                records.dedup();
                message = match commit {
                    CommitMessage::Generated => {
                        build_commit_message(&then, committed.as_ref(), &records)
                    }
                    CommitMessage::Given(message) => message.clone(),
                };
                let naming = judging.naming();
                let naming = naming.and_by_name(
                    "lock --commit",
                    follow.iter().flat_map(|it| &it.moves_pins).cloned(),
                );
                notes = crate::repin::repins_between(committed.as_ref(), &then, &naming);
                beside.authored.turns.insert(0, toml);
                beside.authored.turns.push(lock);
            }
        }
        let turning = Turning {
            beside,
            message,
            notes,
            file: manifest.clone(),
            carries_more: false,
            came,
        };
        let look = at.turned(draft, turning, String::new(), false)?;
        if matches!(look.comes, Comes::ACommit(_)) {
            crate::commit_identity::require(relocking.verb, [(vcs, dir.as_path())])?;
        }
        Ok(Locked {
            look,
            views: Rc::clone(&at.views),
            judging,
            writes_lock,
            told,
            follow,
        })
    }

    /// Put into the draft what the `changes` of the members' entries come to
    /// outside the project, and answer what is to be said of it.
    fn carried(
        &self,
        draft: &mut Draft<Commit>,
        views: &Views,
        verb: &'static str,
        changes: &Changes,
        manifest: &Manifest,
        judging: &mut Judging,
    ) -> anyhow::Result<Vec<String>> {
        let mut told = Vec::new();
        for change in changes.of("url") {
            let checkout = self.ctx.checkout_of(&change.path);
            let dir = checkout.path();
            if !dir.exists() {
                continue;
            }
            let vcs = vcs_for(change.now.vcs_type);
            let relinking = crate::member_url::judge_relink(
                vcs.as_ref(),
                views,
                &change.path,
                dir,
                &change.was.url,
                &change.now.url,
                verb,
                &mut judging.refusals,
            )?;
            relinking.planned(vcs.as_ref(), dir, draft)?;
            let line = relinking.describe(vcs.as_ref(), &change.path);
            told.extend(line.map(|line| format!("rwv {verb}: {line}")));
        }
        for change in changes.of("role") {
            let of = (self.ctx.active_path(), &self.name);
            let settled = super::settles_files(draft, of, &change.path, manifest);
            if let Err(why) = settled {
                crate::member_url::merge_refusal(&mut judging.refusals, why)?;
            }
        }
        Ok(told)
    }
}

/// The text of a file that comes from `text` to say `then`. The line ends are its
/// own unless it `is_edited`: a checkout that converts them has it with others.
fn lock_text(text: Option<&[u8]>, is_edited: bool, then: &LockFile) -> anyhow::Result<Vec<u8>> {
    let new = crate::lock::render(then)?;
    let ends = text.filter(|_| !is_edited);
    Ok(super::lock::with_line_ends_of(ends, new).into_bytes())
}

impl ProjectAt<'_> {
    /// `path`, whose file comes from what it is in `from` to the text `file`,
    /// committed as it stands then.
    pub(super) fn goes_whole(
        &self,
        path: &str,
        from: Texts,
        file: Vec<u8>,
    ) -> anyhow::Result<Turn> {
        let committed = match from.committed.as_ref() == Some(&file) {
            true => file.clone(),
            false => self.taken_in(path, &file)?,
        };
        let to = InEach {
            staged: Some(committed.clone()),
            committed: Some(committed),
            file: Some(file),
        };
        Ok(Turn::new(path.to_owned(), from, to))
    }

    /// Keep what is marked for commit of a file that is neither committed nor in
    /// the file, before another text takes its place.
    pub(super) fn keeps_marked_alone(
        &self,
        draft: &mut Draft<Commit>,
        turns: [&Turn; 2],
    ) -> anyhow::Result<Option<String>> {
        let mut alone = Vec::new();
        for Turn { path, from, .. } in turns {
            let Some(staged) = &from.staged else { continue };
            if from.staged == from.committed || from.staged == from.file {
                continue;
            }
            let file = from.file.as_ref().map(|file| self.taken_in(path, file));
            if file.transpose()?.as_ref() != Some(staged) {
                alone.push(path.as_str());
            }
        }
        if alone.is_empty() {
            return Ok(None);
        }
        let marked = alone.iter().map(|path| TreePath::of_text(path));
        let marked = marked.map(|path| PathAt::new(&self.at, path));
        let marked: Vec<Kept> = marked.map(Persons::StagedText).map(Kept::Persons).collect();
        let kept = self.restore_point(draft, &marked)?;
        Ok(kept.map(|name| {
            format!(
                "{}: what was marked for commit of {} is kept as restore point {name} (`rwv \
                 restore-point list`)",
                self.label(),
                alone.join(", ")
            )
        }))
    }

    /// rwv's part of each file where the committed one isn't what stands there,
    /// for a `manifest` that says what the committed one does. Nothing else is
    /// written anew, and nothing while a member's folder is missing.
    fn brought_along(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        manifest: &Manifest,
        lock: Option<LockWritten>,
    ) -> anyhow::Result<Beside> {
        let session = &WorkspaceSession::new(self.root);
        let members = &InOneLook::new(asking);
        let files = ProjectFiles::new(self.vcs, session, self.project, manifest, manifest);
        let files = files.reading(members);
        let differing = self.with_another_part(asking, &files, manifest)?;
        if differing.is_empty() {
            if let Some(lock) = &lock {
                self.notes_lock_alone(asking, draft, lock)?;
            }
            return Ok(Beside {
                is_partial: true,
                ..Beside::default()
            });
        }
        let (both, only) = ([&files; 2], Some(&differing));
        let mut authored =
            self.authored(asking, draft, session, both, [manifest; 2], false, only)?;
        authored.lock = lock;
        authored.old_locks = self.old_locks(&files, &authored)?;
        self.notes(asking, draft, &files, &authored, None)?;
        let anew = authored.turns.iter();
        let anew = anew.filter(|turn| turn.from.file != turn.to.file);
        let anew: Vec<&str> = anew.map(|turn| turn.path.as_str()).collect();
        if !anew.is_empty() {
            let line = format!(
                "rwv's part of {} is written anew, as rwv.toml has it",
                anew.join(", ")
            );
            authored.told.push(line);
        }
        Ok(Beside {
            authored,
            is_partial: true,
            ..Beside::default()
        })
    }

    /// The files where rwv's part, on disk and in the commit, isn't the same.
    fn with_another_part(
        &self,
        asking: &Snapshot<'_>,
        files: &ProjectFiles<'_>,
        manifest: &Manifest,
    ) -> anyhow::Result<BTreeSet<String>> {
        let own = [Manifest::FILE_NAME, LockFile::FILE_NAME];
        let edits = self.seen.edits.iter().filter(|edit| edit.is_tracked());
        let edited: BTreeSet<&str> = edits
            .map(|edit| edit.path.as_str())
            .filter(|path| !own.contains(path))
            .collect();
        let is_as_committed = edited.is_empty() && self.behind.left.is_none();
        if is_as_committed || !missing_active_members(self.root, manifest.iter_entries()).is_empty()
        {
            return Ok(BTreeSet::new());
        }
        let shared: BTreeSet<String> = files.shared().map(str::to_owned).collect();
        let links = self.links_among(&shared)?;
        let mut differing = BTreeSet::new();
        for (path, recorded) in &self.recorded(&shared)? {
            let file = match links.contains(path) {
                true => files.on_disk(path)?,
                false => self.texts_with(asking, path, recorded)?.file,
            };
            if files.have_other_parts(path, recorded.committed.as_deref(), file.as_deref())? {
                differing.insert(path.clone());
            }
        }
        Ok(differing)
    }
}

impl Locked {
    /// Say what was written. The pins that were left as they were are given back.
    fn tell(mut self, project: &Project<'_>, verb: &'static str, commits: bool) -> Vec<PinLeft> {
        let brought = brought(&project.name, &self.look.behind).filter(|_| !commits);
        brought.iter().for_each(|line| eprintln!("{line}"));
        let of = (&project.name, &self.look.file);
        let (views, wrote) = (&*self.views, self.writes_lock);
        self.judging.tell(views, project.ctx, verb, of, wrote);
        self.told.iter().for_each(|line| eprintln!("{line}"));
        if let Some(why) = (self.follow.as_ref()).and_then(|it| it.tell(views, verb).err()) {
            eprintln!("[warning] core: {why:#}");
        }
        if commits {
            if !matches!(self.look.comes, Comes::ACommit(_)) {
                eprintln!("Lock unchanged, nothing to commit.");
            }
            self.look.tell_beside(project);
        }
        self.judging.left
    }
}
