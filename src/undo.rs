//! `rwv undo`: the last finished verb taken back, or one its log entry names.

use crate::refusal::RefusalKind;
use crate::workspace::WorkspaceContext;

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
             changed. `git reflog` in each repo names where its branches stood"
        );
    }
    #[cfg(feature = "jj-engine")]
    logged::run(ctx, request)?;
    #[cfg(not(feature = "jj-engine"))]
    let _ = (ctx, request);
    Ok(())
}

#[cfg(feature = "jj-engine")]
mod logged {
    use super::Request;
    use crate::jj::undo::{self, Obstacle, Settled};
    use crate::oplog::entry::{Entry, State, Who};
    use crate::oplog::Log;
    use crate::path_spelling::CanonicalPath;
    use crate::refusal::RefusalKind;
    use crate::workspace::{rwv_line, WorkspaceContext};
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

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

    struct Seen {
        /// Newest first.
        entries: Vec<Entry>,
        states: BTreeMap<String, State>,
        unreadable: Vec<String>,
    }

    fn see(primary: &Path) -> anyhow::Result<Seen> {
        let log = Log::in_primary(primary);
        let (mut entries, unreadable) = log.entries()?;
        entries.sort_by(|a, b| b.head.id.cmp(&a.head.id));
        Ok(Seen {
            entries,
            states: log.states()?,
            unreadable: unreadable.iter().map(ToString::to_string).collect(),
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
                    println!(
                        "{} was cut short. The next rwv command that writes in this weave settles \
                         that first, so what an undo would do then cannot be said yet.",
                        described(&waits)
                    );
                    return Ok(());
                }
            }
            false => {
                let settled = undo::settle_killed(&primary)?;
                if say_settled(&primary, &settled, &here, wanted)? {
                    return Ok(());
                }
            }
        }
        let seen = see(&primary)?;
        let of = match wanted {
            Some(id) => named(&primary, &seen, id)?,
            None => newest(&seen, &here)?,
        };
        take_back(&primary, of, &here, request.dry_run)
    }

    /// Say what was settled of what this call was to undo; whether that was
    /// all it was asked.
    fn say_settled(
        primary: &Path,
        settled: &[(Entry, Settled)],
        here: &str,
        wanted: Option<&str>,
    ) -> anyhow::Result<bool> {
        let mut said = false;
        for (entry, settled) in settled {
            let of = entry.head.takes_back.as_deref();
            let asked = match wanted {
                Some(id) => entry.head.id == id || of == Some(id),
                None => {
                    entry.who.workspace == here || entry.head.workspaces.iter().any(|w| w == here)
                }
            };
            if !asked {
                continue;
            }
            match (settled, of) {
                (Settled::Finished, Some(of)) => {
                    let of = Log::in_primary(primary).entry(of)?;
                    println!(
                        "{} was being taken back when that was cut short. It is finished now, as \
                         log entry {}.",
                        described(&of),
                        entry.head.id
                    );
                }
                (Settled::Finished, None) => {
                    println!("{} was cut short, and is settled now.", described(entry));
                }
                (Settled::TakenBack, _) => {
                    println!(
                        "{} was cut short, and what it did is taken back now.",
                        described(entry)
                    );
                }
            }
            said = true;
        }
        if said {
            println!("Nothing else was undone: run `rwv undo` again for that.");
        }
        Ok(said)
    }

    fn list(primary: &Path) -> anyhow::Result<()> {
        let seen = see(primary)?;
        if seen.entries.is_empty() && seen.unreadable.is_empty() {
            println!("the operation log is empty");
        }
        for entry in &seen.entries {
            let state = match &seen.states[&entry.head.id] {
                State::Open => "not finished".to_owned(),
                State::Stopped => "stopped".to_owned(),
                State::Ended => "done".to_owned(),
                State::GoingBack { by } => format!("being taken back by {by}"),
                State::TakenBack { by } => format!("taken back by {by}"),
            };
            let of = match &entry.head.takes_back {
                Some(of) => format!(", which takes back {of}"),
                None => String::new(),
            };
            println!(
                "{}  {}  {}\n    `{}`{of}\n    {state}",
                entry.head.id,
                at(entry.head.created_ms),
                entry.who.workspace,
                line_of(entry),
            );
        }
        for why in &seen.unreadable {
            println!("not readable: {why}");
        }
        Ok(())
    }

    fn stands(seen: &Seen, entry: &Entry) -> bool {
        seen.states[&entry.head.id] == State::Ended
            && entry.head.takes_back.is_none()
            && !undo::changes_nothing(entry)
    }

    fn newest<'a>(seen: &'a Seen, here: &str) -> anyhow::Result<&'a Entry> {
        let of_here = |e: &&Entry| e.who.workspace == here;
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

    fn blocked(entry: &Entry, obstacles: &[Obstacle]) -> anyhow::Error {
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
        crate::refusal::refusal(RefusalKind::UndoBlocked, text)
    }

    fn take_back(primary: &Path, of: &Entry, here: &str, dry_run: bool) -> anyhow::Result<()> {
        println!("{}", described(of));
        let plan = undo::ended(primary, of, !dry_run)?.map_err(|all| blocked(of, &all))?;
        let (lines, left) = (plan.lines(), plan.left(Path::new(&of.who.workspace)));
        if plan.is_empty() {
            crate::refuse!(
                RefusalKind::AlreadyUndone,
                "nothing log entry {} changed stands any more: each thing is as it was before it. \
                 Nothing was changed",
                of.head.id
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
        lines.iter().for_each(|line| println!("  {line}"));
        if !left.is_empty() {
            println!("not put back:");
            left.iter().for_each(|line| println!("  {line}"));
        }
        match by {
            None => println!("dry run: nothing was changed; without --dry-run this is done"),
            Some(by) => println!(
                "undone, as log entry {id}; `rwv undo {id}` does it again",
                id = by.head.id
            ),
        }
        Ok(())
    }
}
