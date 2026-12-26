//! `rwv undo`: the last finished verb taken back, or one its log entry names.

use crate::refusal::RefusalKind;
use crate::workspace::WorkspaceContext;
use std::path::Path;

/// What `rwv undo` was asked to do.
pub struct Request {
    pub entry: Option<String>,
    pub list: bool,
    pub dry_run: bool,
}

pub fn run(ctx: &WorkspaceContext, request: &Request) -> anyhow::Result<()> {
    if crate::engine::running() == crate::engine::Engine::Git {
        crate::refuse!(
            RefusalKind::NoOperationLog,
            "`rwv undo` works from the operation log, and this rwv keeps none: only an rwv built \
             with the `jj-engine` feature writes it, for the verbs it runs itself. Nothing was \
             changed. A verb that stopped part way is taken back by `rwv abort`, which needs no log"
        );
    }
    #[cfg(feature = "jj-engine")]
    logged::run(ctx, request)?;
    #[cfg(not(feature = "jj-engine"))]
    let _ = (ctx, request);
    Ok(())
}

/// Say that the verb `name`, typed in a workspace that `at` gives with its
/// primary, is not undone, and `why`.
pub(crate) fn not_undone(
    name: String,
    why: &'static str,
    at: impl Fn() -> Option<(std::path::PathBuf, std::path::PathBuf)> + Send + 'static,
) {
    #[cfg(feature = "jj-engine")]
    if crate::engine::running() == crate::engine::Engine::Jj {
        crate::oplog::running::not_undone(crate::oplog::running::NotUndone {
            name,
            why,
            at: Box::new(at),
        });
    }
    #[cfg(not(feature = "jj-engine"))]
    let _ = (name, why, at);
}

/// Called before the first change of a verb whose changes no engine records.
pub(crate) fn changes_something() -> anyhow::Result<()> {
    #[cfg(feature = "jj-engine")]
    crate::oplog::running::changes_something()?;
    Ok(())
}

/// Make `write`, which leaves `new` at `path`, said to the running verb's log
/// entry first.
pub(crate) fn file_changes(
    path: &Path,
    new: &[u8],
    write: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    #[cfg(feature = "jj-engine")]
    return crate::oplog::running::file(path, Some(new), write);
    #[cfg(not(feature = "jj-engine"))]
    {
        let _ = (path, new);
        write()
    }
}

/// Have the running verb hold `workweave` in the log, which it makes or removes,
/// and not the workspace it was typed in.
pub(crate) fn writes_only_in(workweave: &Path) {
    #[cfg(feature = "jj-engine")]
    crate::oplog::running::writes_only_in(workweave);
    #[cfg(not(feature = "jj-engine"))]
    let _ = workweave;
}

/// Have the log not say of the operation of `op`, which `rwv abort` put back
/// whole, that it is not undone.
pub(crate) fn aborted(op: &crate::op_state::ResolvedOwner) -> anyhow::Result<()> {
    #[cfg(feature = "jj-engine")]
    if let (Ok(began), Ok(owner)) = (
        gix::date::parse(&op.record.started_at, None),
        WorkspaceContext::resolve_unbound(op.owner_workspace.as_path()),
    ) {
        crate::oplog::Log::in_primary(owner.primary_path()).drop_not_undone(
            (
                &crate::op_state::verb_words(op.record.verb),
                &crate::oplog::running::spelled(op.owner_workspace.as_path()),
            ),
            began.seconds.unsigned_abs() * 1000,
        )?;
    }
    #[cfg(not(feature = "jj-engine"))]
    let _ = op;
    Ok(())
}

/// Have the log hold nothing open of the operation `record` in `workweave`,
/// whose project checkout is gone: the delete of the workweave is its end.
pub(crate) fn ends_with_its_workweave(
    primary: &Path,
    workweave: &Path,
    record: &crate::op_state::OwnerRecord,
) -> anyhow::Result<()> {
    #[cfg(feature = "jj-engine")]
    if crate::engine::running() == crate::engine::Engine::Jj {
        let verb = crate::op_state::verb_words(record.verb);
        let why = format!(
            "the project's checkout was gone from the workweave `rwv {verb}` was stopped in, and \
             `rwv workweave delete` ended it there; what it had done until then stands"
        );
        crate::jj::undo::end_lost(primary, workweave, &why)?;
    }
    #[cfg(not(feature = "jj-engine"))]
    let _ = (primary, workweave, record);
    Ok(())
}

/// Have the running verb's entry say `text` of what an undo of it does not
/// bring back.
pub(crate) fn goes_for_good(text: &str) -> anyhow::Result<()> {
    #[cfg(feature = "jj-engine")]
    crate::oplog::running::note("", text)?;
    #[cfg(not(feature = "jj-engine"))]
    let _ = text;
    Ok(())
}

/// That what an undo could bring back goes with the store at `store`, where
/// nothing but the log holds it there.
pub(crate) fn goes_with_store(primary: &Path, store: &Path) -> Option<String> {
    #[cfg(feature = "jj-engine")]
    if crate::engine::running() == crate::engine::Engine::Jj {
        return logged::goes_with_store(primary, store);
    }
    #[cfg(not(feature = "jj-engine"))]
    let _ = (primary, store);
    None
}

/// Drop each log entry this release cannot read that counts as open here, and
/// say whether there was one.
pub fn discard_unreadable_entries(
    ctx: &WorkspaceContext,
    output: crate::parallel::OutputMode,
) -> anyhow::Result<bool> {
    #[cfg(not(feature = "jj-engine"))]
    let _ = ctx;
    let dropped: Vec<String> = match crate::engine::running() {
        #[cfg(feature = "jj-engine")]
        crate::engine::Engine::Jj => {
            crate::jj::undo::discard_unreadable(ctx.primary_path(), ctx.active_path())?
        }
        _ => Vec::new(),
    };
    dropped.iter().for_each(|line| eprintln!("{line}"));
    if output.is_json() && !dropped.is_empty() {
        let said = crate::sync::AbortJsonOutput {
            schema_url: crate::sync::ABORT_SCHEMA_URL.to_owned(),
            how: crate::sync::AbortHow::DiscardedUnreadableRecord,
            stays: Vec::new(),
            operation: None,
        };
        outln!("{}", serde_json::to_string_pretty(&said)?);
    }
    Ok(!dropped.is_empty())
}

#[cfg(feature = "jj-engine")]
mod logged {
    use super::Request;
    use crate::jj::undo::{self, Obstacle};
    use crate::oplog::entry::{Entry, State, Who};
    use crate::oplog::Log;
    use crate::path_spelling::CanonicalPath;
    use crate::refusal::RefusalKind;
    use crate::workspace::{rwv_line, WorkspaceContext};
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    /// How many times an undo is planned anew where the log changed under it.
    const PLANS: usize = 3;

    fn at(ms: u64) -> String {
        let time = gix::date::Time::new((ms / 1000) as i64, 0);
        time.format_or_unix(gix::date::time::format::ISO8601)
    }

    fn line_of(entry: &Entry) -> String {
        let args: Vec<_> = entry
            .args
            .iter()
            .map(|arg| crate::path_spelling::command_word(Path::new(arg)))
            .collect();
        match args.is_empty() {
            true => format!("rwv {}", entry.verb),
            false => format!("rwv {}", args.join(" ")),
        }
    }

    /// The verb, when and where it ran, and the entry's id.
    fn described(entry: &Entry) -> String {
        format!(
            "`{}`, run {} in {} (log entry {})",
            line_of(entry),
            at(entry.head.created_ms),
            entry.who.workspace,
            entry.head.id
        )
    }

    pub(super) fn goes_with_store(primary: &Path, store: &Path) -> Option<String> {
        let of = match undo::last_held_in(primary, store) {
            Ok(entries) if entries.is_empty() => return None,
            Ok(entries) => {
                let each = entries.iter().map(|e| {
                    let id = &e.head.id;
                    format!("`{}` (log entry {id})", line_of(e))
                });
                each.collect::<Vec<_>>().join(", ")
            }
            Err(e) => format!("the verbs run here, which cannot be told ({e:#}),"),
        };
        Some(format!(
            "what `rwv undo` could have brought back of {of} goes with the clone"
        ))
    }

    struct Seen {
        /// Newest first.
        entries: Vec<Entry>,
        states: BTreeMap<String, State>,
        unreadable: Vec<String>,
    }

    fn see(primary: &Path) -> anyhow::Result<Seen> {
        let log = Log::in_primary(primary);
        let mut seeing = log.see()?;
        seeing.entries.sort_by(|a, b| b.head.id.cmp(&a.head.id));
        Ok(Seen {
            entries: seeing.entries,
            states: seeing.states,
            unreadable: seeing.unreadable.iter().map(ToString::to_string).collect(),
        })
    }

    pub(super) fn run(ctx: &WorkspaceContext, request: &Request) -> anyhow::Result<()> {
        let primary = ctx.primary_path().to_path_buf();
        if request.list {
            return list(&primary);
        }
        let here = CanonicalPath::of(ctx.active_path());
        let here = here.as_path().display().to_string();
        let wanted = request.entry.as_deref();
        match request.dry_run {
            true => {
                if let Some(waits) = undo::waits_to_be_settled(&primary)? {
                    outln!(
                        "{} was cut short. The next rwv command that writes in this weave settles \
                         that first, so what an undo would do then cannot be said yet.",
                        described(&waits)
                    );
                    return Ok(());
                }
            }
            false => {
                let settled = undo::settle_killed(&primary)?;
                if settled.iter().any(|entry| is_asked(entry, &here, wanted)) {
                    outln!("Nothing else was undone: run `rwv undo` again for that.");
                    return Ok(());
                }
            }
        }
        let mut target = wanted.map(str::to_owned);
        for attempt in 1..=PLANS {
            let seen = see(&primary)?;
            let of = match &target {
                Some(id) => named(&primary, &seen, id)?,
                None => newest(&primary, &seen, &here)?,
            };
            target.get_or_insert_with(|| of.head.id.clone());
            match take_back(
                &primary,
                &seen,
                of,
                &here,
                request.dry_run,
                wanted.is_none(),
            ) {
                Err(e) if e.is::<undo::Stale>() && attempt < PLANS => continue,
                done => return done,
            }
        }
        unreachable!("the last attempt returns")
    }

    /// Whether settling `entry`, which a kill had cut short, is what this call
    /// was for.
    fn is_asked(entry: &Entry, here: &str, wanted: Option<&str>) -> bool {
        match wanted {
            Some(id) => entry.head.id == id || entry.head.takes_back.as_deref() == Some(id),
            None => entry.who.workspace == here || entry.head.workspaces.iter().any(|w| w == here),
        }
    }

    fn list(primary: &Path) -> anyhow::Result<()> {
        let seen = see(primary)?;
        if seen.entries.is_empty() && seen.unreadable.is_empty() {
            outln!("the operation log is empty");
        }
        let mut kept = undo::Kept::default();
        for entry in &seen.entries {
            let state = match &seen.states[&entry.head.id] {
                State::Open => "not finished".to_owned(),
                State::Stopped => "stopped".to_owned(),
                State::Ended => {
                    let why = match entry.not_undone() {
                        Some(why) => Some(why.to_owned()),
                        None => kept.lost(primary, entry)?.map(|lost| lost.to_string()),
                    };
                    match why {
                        Some(why) => format!("done; cannot be undone: {why}"),
                        None => "done".to_owned(),
                    }
                }
                State::GoingBack { by } => format!("being taken back by {by}"),
                State::TakenBack { by } => format!("taken back by {by}"),
            };
            let of = match &entry.head.takes_back {
                Some(of) => format!(", which takes back {of}"),
                None => String::new(),
            };
            outln!(
                "{}  {}  {}\n    `{}`{of}\n    {state}",
                entry.head.id,
                at(entry.head.created_ms),
                entry.who.workspace,
                line_of(entry),
            );
        }
        for why in &seen.unreadable {
            outln!("not readable: {why}");
        }
        Ok(())
    }

    fn stands(seen: &Seen, entry: &Entry) -> bool {
        seen.states[&entry.head.id] == State::Ended
            && entry.head.takes_back.is_none()
            && !undo::changes_nothing(entry)
    }

    fn newest<'a>(primary: &Path, seen: &'a Seen, here: &str) -> anyhow::Result<&'a Entry> {
        let of_here = |e: &&Entry| e.who.workspace == here;
        let is_first = |e: &&Entry| e.not_undone().is_some() || stands(seen, e);
        refuse_to_guess(primary, seen, here)?;
        let own = seen.entries.iter().filter(of_here).filter(is_first);
        let passed = own.clone().take_while(|e| e.not_undone().is_some());
        let passed: Vec<&Entry> = passed.collect();
        if !passed.is_empty() {
            let mut kept = undo::Kept::default();
            let mut before = None;
            for entry in own.skip(passed.len()) {
                if kept.lost(primary, entry)?.is_none() {
                    before = Some(entry);
                    break;
                }
            }
            refuse_to_pass(&passed, before)?;
        }
        let mut standing = seen.entries.iter().filter(|e| stands(seen, e));
        if let Some(found) = standing.clone().find(of_here) {
            return Ok(found);
        }
        let touched = standing.find(|e| {
            e.head.workspaces.iter().any(|w| w == here) || undo::touches(e, Path::new(here))
        });
        match touched {
            Some(entry) => crate::refuse!(
                RefusalKind::NothingToUndo,
                "no verb run in {here} is left to undo. The newest that changed something here ran \
                 elsewhere: {}. This takes it back:\n  rwv undo {}",
                described(entry),
                entry.head.id
            ),
            None => crate::refuse!(
                RefusalKind::NothingToUndo,
                "no verb run in {here} is left to undo; `rwv undo --list` lists every entry of the \
                 operation log"
            ),
        }
    }

    /// Refuse where the newest verb of the weave was run in a workspace that is
    /// gone, since whoever goes on `here` after it may mean that one.
    fn refuse_to_guess(primary: &Path, seen: &Seen, here: &str) -> anyhow::Result<()> {
        let is_primary = CanonicalPath::of(primary) == CanonicalPath::of(Path::new(here));
        let of_here = |e: &&Entry| e.who.workspace == here;
        let of_a_gone_one = |e: &&Entry| {
            !Path::new(&e.who.workspace).is_dir()
                && stands(seen, e)
                && (is_primary || undo::touches(e, Path::new(here)))
        };
        let is_known = |e: &&Entry| e.not_undone().is_some() || stands(seen, e);
        let known = seen.entries.iter().filter(is_known);
        let mut since = known.clone().take_while(|e| !of_here(e));
        let own = known.clone().filter(of_here).find(|e| stands(seen, e));
        let (Some(gone), Some(own)) = (since.find(of_a_gone_one), own) else {
            return Ok(());
        };
        crate::refuse!(
            RefusalKind::UndoAmbiguous,
            "which verb to take back is not clear, and nothing was changed. The newest is {}, and \
             that workspace is gone. The newest run in {here} is older: {}. Name the one you \
             mean:\n  rwv undo {}\n  rwv undo {}",
            described(gone),
            described(own),
            gone.head.id,
            own.head.id
        )
    }

    /// Refuse where the newest verbs run here, `passed`, are not undone;
    /// `before` is the one an undo by its id takes back.
    fn refuse_to_pass(passed: &[&Entry], before: Option<&Entry>) -> anyhow::Result<()> {
        let each: Vec<String> = passed.iter().map(|e| not_undone(e)).collect();
        let before = match before {
            Some(entry) => format!(
                "This takes back the one before, {}:\n  rwv undo {}",
                described(entry),
                entry.head.id
            ),
            None => "No verb run here before that is left to undo either".to_owned(),
        };
        crate::refuse!(
            RefusalKind::NotUndone,
            "{}\nNothing was changed. {before}",
            each.join("\n")
        )
    }

    fn not_undone(entry: &Entry) -> String {
        let why = entry.not_undone().unwrap_or_default();
        format!("{} cannot be undone: {why}.", described(entry))
    }

    fn named<'a>(primary: &Path, seen: &'a Seen, id: &str) -> anyhow::Result<&'a Entry> {
        let Some(entry) = seen.entries.iter().find(|e| e.head.id == id) else {
            Log::in_primary(primary).refuse_unreadable(id)?;
            crate::refuse!(
                RefusalKind::NoSuchLogEntry,
                "the operation log of {} has no entry {id}; `rwv undo --list` lists those it has",
                primary.display()
            );
        };
        let workspace = PathBuf::from(&entry.head.workspaces[0]);
        match &seen.states[id] {
            State::TakenBack { by } => crate::refuse!(
                RefusalKind::AlreadyUndone,
                "{} is taken back already, by log entry {by}. Nothing was changed.{}",
                described(entry),
                match seen
                    .entries
                    .iter()
                    .any(|e| e.head.id == *by && e.verb == "undo")
                {
                    true => format!(" This does it again:\n  rwv undo {by}"),
                    false => String::new(),
                }
            ),
            State::Open | State::Stopped | State::GoingBack { .. } => crate::refuse!(
                RefusalKind::UnfinishedVerb,
                "{} is not finished, and only a finished verb is undone. One of these ends \
                 it:\n  {}\n  {}",
                described(entry),
                rwv_line(&workspace, "abort"),
                rwv_line(&workspace, &format!("{} --continue", entry.verb)),
            ),
            State::Ended if entry.verb == "abort" => refuse_abort(primary, seen, entry),
            State::Ended if entry.not_undone().is_some() => crate::refuse!(
                RefusalKind::NotUndone,
                "{} Nothing was changed",
                not_undone(entry)
            ),
            State::Ended => Ok(entry),
        }
    }

    fn refuse_abort<'a>(primary: &Path, seen: &Seen, entry: &Entry) -> anyhow::Result<&'a Entry> {
        let of = entry.head.takes_back.as_deref();
        let of = seen.entries.iter().find(|e| Some(e.head.id.as_str()) == of);
        let again = of.map_or_else(
            || "Run the verb it ended again".to_owned(),
            |of| {
                format!(
                    "This runs it again:\n  {}",
                    rwv_line(
                        Path::new(&of.who.workspace),
                        line_of(of).trim_start_matches("rwv ")
                    )
                )
            },
        );
        let mut kept = String::new();
        for held in undo::kept_by(primary, entry)? {
            match held.restore_point {
                Some(name) => kept.push_str(&format!(
                    "\nWhere it stops again, this brings the files back as they were:\n  {}",
                    rwv_line(
                        &held.weave,
                        &format!("restore-point restore {} {name}", held.repo)
                    )
                )),
                None => kept.push_str(&format!(
                    "\nThe files as they were are commit {} in {}; its restore point is gone",
                    held.commit, held.repo
                )),
            }
        }
        crate::refuse!(
            RefusalKind::UndoOfAnAbort,
            "{} ended a verb that was not finished, and an abort is not undone: how far that verb \
             had come is not kept. Nothing was changed. {again}{kept}",
            described(entry)
        )
    }

    fn blocked(
        primary: &Path,
        seen: &Seen,
        entry: &Entry,
        obstacles: &[Obstacle],
        newest: bool,
    ) -> anyhow::Result<anyhow::Error> {
        let mut text = format!(
            "log entry {} is not undone, and nothing was changed:",
            entry.head.id
        );
        for obstacle in obstacles {
            text.push_str(&format!("\n- {obstacle}"));
            if let Some(way) = obstacle.way() {
                text.push_str(&format!("\n  to clear it, {way}"));
            }
        }
        let since = seen.entries.iter();
        let since = since.take_while(|e| e.head.id != entry.head.id);
        let of_a_verb: Vec<_> = obstacles
            .iter()
            .filter(|o| o.is_of_a_later_verb())
            .collect();
        let mut lines = Vec::new();
        for later in since {
            let stands = seen.states.get(&later.head.id) == Some(&State::Ended);
            if later.not_undone().is_some() {
                lines.push(not_undone(later));
            } else if stands && of_a_verb.iter().any(|o| o.is_of_what_changed_in(later)) {
                let id = &later.head.id;
                lines.push(format!("{}. `rwv undo {id}` undoes it", described(later)));
            }
        }
        if !lines.is_empty() && !of_a_verb.is_empty() {
            text.push_str("\nWhat stands in the way may be of one of these, run since:");
            for line in lines {
                text.push_str(&format!("\n- {line}"));
            }
        }
        if entry.verb == "land" && obstacles.iter().any(Obstacle::is_others_work) {
            text.push_str(&undo::by_hand(primary, entry)?);
        }
        if newest
            && obstacles
                .iter()
                .any(|o| matches!(o, Obstacle::RepoLeft { .. }))
        {
            text.push_str(
                "\nThis is the newest entry, which a bare `rwv undo` takes back. `rwv undo --list` \
                 lists the others, and `rwv undo <id>` takes back the one named",
            );
        }
        Ok(crate::refusal::refusal(RefusalKind::UndoBlocked, text))
    }

    fn take_back(
        primary: &Path,
        seen: &Seen,
        of: &Entry,
        here: &str,
        dry_run: bool,
        newest: bool,
    ) -> anyhow::Result<()> {
        outln!("{}", described(of));
        let plan = match undo::ended(primary, of, !dry_run)? {
            Ok(plan) => plan,
            Err(all) => return Err(blocked(primary, seen, of, &all, newest)?),
        };
        let (lines, left) = (plan.lines()?, plan.left(of));
        if plan.is_empty() {
            crate::refuse!(
                RefusalKind::AlreadyUndone,
                "nothing log entry {} changed stands any more: each thing is as it was before it. \
                 Nothing was changed{}",
                of.head.id,
                plan.edits_left()
                    .iter()
                    .map(|line| format!(". Not put back: {line}"))
                    .collect::<String>()
            );
        }
        let by = match dry_run {
            true => None,
            false => {
                let args = std::env::args_os().skip(1);
                let args = args.map(|arg| arg.to_string_lossy().into_owned()).collect();
                Some(undo::undo(
                    primary,
                    of,
                    plan,
                    args,
                    Who::this_process(here),
                )?)
            }
        };
        lines.iter().for_each(|line| outln!("  {line}"));
        if !left.is_empty() {
            outln!("not put back:");
            left.iter().for_each(|line| outln!("  {line}"));
        }
        match by {
            None => outln!("dry run: nothing was changed; without --dry-run this is done"),
            Some(by) => outln!(
                "undone, as log entry {id}; `rwv undo {id}` does it again",
                id = by.head.id
            ),
        }
        Ok(())
    }
}
