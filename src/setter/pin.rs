//! `rwv member pin`: one pin of `rwv.lock`, and where its member stands then.

use super::checkout::ProjectAt;
use super::lock::BrokenLock;
use super::{Beside, Comes, Look, Project, Projects, Turning};
use crate::alignment::planned::{Came, Stands};
use crate::alignment::{pin_of, Accounting, Aligner, Member, Pin};
use crate::diagnosis::{Report, State};
use crate::lock::{self, CommitMessage};
use crate::manifest::{LockEntry, LockFile, Manifest, RepoPath};
use crate::owned_state::{OwnTexts, PinSetBy, PinWritten};
use crate::plan::snapshot::Snapshot;
use crate::plan::{Commit, Draft};
use crate::refusal::RefusalKind;
use crate::repin::{Naming, MEMBER_PIN, MEMBER_PIN_HEAD};
use crate::vcs::{vcs_for, CommitId, ResolvedRevisionId, Why};
use crate::views::Views;
use crate::whose::parts::ProjectFiles;
use crate::whose::pins::{Pins, Whose};
use crate::workspace::{Checkout, WorkspaceContext, WorkspaceSession};
use std::rc::Rc;

/// What a look at the member and the project came to.
struct Pinned {
    look: Look<'static>,
    manifest: Manifest,
    to: ResolvedRevisionId,
    /// The lock as it stood, and whether it has another text now.
    old: Option<LockFile>,
    is_written: bool,
    /// The pin stays there whatever is checked out.
    by_word: bool,
    /// `None` where this workspace has no checkout of its own.
    came: Option<Came>,
}

/// Pin `member` at what `rev` names, take its checkout there, and `commit` the pin
/// where asked, all of it or nothing.
pub(crate) fn pin(
    ctx: &WorkspaceContext,
    member: &RepoPath,
    rev: &str,
    commit: Option<&CommitMessage>,
) -> anyhow::Result<()> {
    let projects = Projects::of(&[ctx], crate::git::kept_texts())?;
    let project = projects.last();
    let mut args = vec![member.as_str(), rev];
    args.extend(commit.map(|_| "--commit"));
    let written = projects.writes_what(("member pin", &args), None, &|asking, draft| {
        let at = project.open(asking, Rc::default(), commit.is_some())?;
        project.pinned(&at, asking, draft, member, rev, commit)
    })?;
    let pinned = written.came;
    super::tell_left_by_the_plan(written.ended.as_ref(), &pinned.came);
    pinned.tell(project, member, commit.is_some())?;
    if let (Some(came), Some(ended)) = (&pinned.came, &written.ended) {
        let dir = &project.at.0;
        came.settles(&Views::new(), ctx, dir, "member pin", Some(ended))?;
    }
    if commit.is_none() {
        let brought = super::authored::brought(&project.name, &pinned.look.behind);
        brought.iter().for_each(|line| eprintln!("{line}"));
        return Ok(());
    }
    if !matches!(pinned.look.comes, Comes::ACommit(_)) {
        eprintln!("Lock unchanged, nothing to commit.");
    }
    pinned.look.tell_beside(project);
    Ok(())
}

impl Pinned {
    fn tell(&self, project: &Project<'_>, path: &RepoPath, commits: bool) -> anyhow::Result<()> {
        let (views, ctx, to) = (&Views::new(), project.ctx, &self.to);
        let lock_path = LockFile::path_in(&project.at.0);
        match self.is_written {
            true => eprintln!("Wrote {lock_path}"),
            false => eprintln!("{lock_path} is unchanged"),
        }
        let was = self.old.as_ref().and_then(|lock| lock.get_entry(path));
        eprintln!(
            "rwv member pin: {path}: pinned at {} (was {})",
            to.id().short(),
            was.map_or("none", |was| was.version.short())
        );
        if self.by_word {
            eprintln!(
                "rwv member pin: {path}: `rwv lock` leaves it there, whatever is checked out, \
                 until\n    {}",
                lock::follow_the_checkout(path)
            );
        }
        let entry = self.manifest.get_entry(path);
        let entry = entry.expect("it has just been pinned");
        let (vcs, checkout) = (vcs_for(entry.vcs_type), ctx.checkout_of(path));
        let (vcs, dir) = (vcs.as_ref(), checkout.path());
        let old_pin = match pin_of(vcs, views, dir, self.old.as_ref(), path) {
            Err(e) if matches!(e.why(), Some(Why::Ambiguous { .. })) => Pin::Unreachable,
            other => other?,
        };
        if let Pin::At(was) = old_pin {
            lock::report_backward_repin(vcs, views, dir, "member pin", path, &was, to)?;
        }
        let Some(came) = &self.came else {
            eprintln!(
                "rwv member pin: {path}: this workspace holds no checkout of it; `rwv update` \
                 creates one at the pin"
            );
            return Ok(());
        };
        came.tell("member pin");
        let named = crate::workspace::quoted(&path.as_path());
        let line = format!("rwv member pin {named} {} --commit", to.id().as_str());
        let next = (!commits).then(|| crate::workspace::spelled_here(line));
        let member = Member {
            path,
            entry,
            dir,
            vcs,
        };
        let of = (&project.name, &self.manifest);
        crate::member_pin::report_standing(views, ctx, of, &member, to, next)
    }
}

impl Project<'_> {
    fn pinned(
        &self,
        at: &ProjectAt<'_>,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        path: &RepoPath,
        rev: &str,
        commit: Option<&CommitMessage>,
    ) -> anyhow::Result<Pinned> {
        let (ctx, views, root) = (self.ctx, &*at.views, self.ctx.active_path());
        crate::branch::require_recorded_unwritten(views, ctx)?;
        let listed = at.listed(asking, false)?;
        let manifest = &listed.declared.file;
        let Some(entry) = manifest.get_entry(path) else {
            crate::refuse!(
                RefusalKind::RepoNotInManifest,
                "path '{}' not found in manifest",
                path.as_str()
            );
        };
        let old = listed.lock()?;
        let accounting = Accounting::scan_sharing(views, ctx.primary_path(), root, &self.name)?;
        let aligner = Aligner::open(views, root, &self.name, accounting)?;
        lock::refuse_detached(views, &aligner, &self.name)?;

        let checkout = ctx.checkout_of(path);
        let dir = checkout.path();
        if !dir.exists() {
            return Err(crate::untokened!(
                Owed,
                "{path}: clone missing on disk; run `rwv update` to re-materialize it, then \
                 re-run `rwv member pin`"
            ));
        }
        let vcs = vcs_for(entry.vcs_type);
        let Some(to) = crate::member_pin::resolve_pin_target(vcs.as_ref(), views, dir, rev)? else {
            return Err(State::NameNoSuchBranch
                .of(path)
                .member()
                .subject(rev)
                .checkout(dir)
                .judge(vcs.as_ref())
                .refused());
        };
        let pinned = LockEntry {
            vcs_type: entry.vcs_type,
            url: entry.url.clone(),
            version: to.id().clone(),
        };
        let edit = |lock: &mut LockFile| {
            lock.insert_entry(path.clone(), pinned.clone());
        };
        let relocked = at.relocked(listed.lock_texts()?, BrokenLock::GivesWay, &edit)?;
        let new = lock::with_pins(manifest, old.as_ref(), [(path, &to)]);
        let is_primary = matches!(ctx.checkout, Checkout::Primary { .. });
        let aligns = is_primary || checkout.is_workweave_slot();
        let of = (path, entry);
        let mut stands = Stands::planned(views, of, dir.to_path_buf(), |member| {
            aligner.plan(views, member, Some(&new))
        })?;
        let held = match aligns {
            true => stands.held(views, &aligner, Some(&new), false)?,
            false => Vec::new(),
        };
        let mut refusals = Report::default();
        let lines = crate::member_pin::refusals_over(views, &stands.member(), &stands.plan, held)?;
        lines.into_iter().for_each(|line| refusals.add(line));
        refusals.into_result()?;

        let committed = relocked.committed.as_ref();
        let over = committed.and_then(|lock| Some(lock.get_entry(path)?.version.clone()));
        let head = views.head(vcs.as_ref(), dir).ok();
        let is_checked_out = head.is_some_and(|head| head.id() == to.id());
        let by_word =
            !is_checked_out && !self.is_first(manifest, path, old.as_ref(), over.as_ref(), &to)?;
        let mut came = aligns.then(Came::default);
        if let Some(came) = &mut came {
            stands.leads(views, (asking, draft), (&aligner, &self.name), came)?;
        }

        let noted = PinWritten {
            pin: to.id().clone(),
            over: over.clone(),
            set_by: match by_word {
                true => PinSetBy::Person,
                false => PinSetBy::Rwv,
            },
        };
        let written = &relocked.written;
        at.notes_alone(asking, draft, &|own: &mut OwnTexts| {
            written.iter().for_each(|written| written.note(own));
            own.pins.insert(path.clone(), noted.clone());
        })?;
        let is_written = written.is_some();
        let verb = match by_word {
            true => MEMBER_PIN,
            false => MEMBER_PIN_HEAD,
        };
        let named = (over.is_some() || by_word).then(|| path.clone());
        let message = match commit {
            Some(CommitMessage::Given(message)) => message.clone(),
            _ => lock::build_commit_message(&relocked.committed_then, committed, &[]),
        };
        let notes = relocked.repins(&Naming::by_name(verb, named));
        let mut beside = Beside {
            is_partial: true,
            ..Beside::default()
        };
        beside.authored.turns.push(relocked.turn);
        let turning = Turning {
            beside,
            message,
            notes,
            file: manifest.clone(),
            carries_more: false,
            came: None,
        };
        let look = at.turned(draft, turning, String::new(), commit.is_none())?;
        if matches!(look.comes, Comes::ACommit(_)) {
            let project = (self.vcs.as_ref(), self.at.0.as_path());
            crate::commit_identity::require("member pin", [project])?;
        }
        Ok(Pinned {
            look,
            manifest: manifest.clone(),
            to,
            old,
            is_written,
            by_word,
            came,
        })
    }

    /// Whether it is the first pin the member gets, which decides nothing: no commit
    /// has one, and what the file has is rwv's.
    fn is_first(
        &self,
        manifest: &Manifest,
        path: &RepoPath,
        old: Option<&LockFile>,
        committed: Option<&CommitId>,
        to: &ResolvedRevisionId,
    ) -> anyhow::Result<bool> {
        let was = old.and_then(|lock| lock.get_entry(path));
        if committed.is_some() || was.is_some_and(|was| was.version != *to.id()) {
            return Ok(false);
        }
        let (vcs, root) = (self.vcs.as_ref(), self.ctx.active_path());
        let session = WorkspaceSession::new(root);
        let files = ProjectFiles::new(vcs, &session, &self.name, manifest, manifest);
        let mut pins = Pins::of(vcs, files, root, None, None);
        let whose = pins.each(was.map(|_| path))?;
        Ok(whose.values().all(|whose| *whose == Whose::Rwvs))
    }
}
