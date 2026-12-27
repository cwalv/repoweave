//! `integrate` and `resume` on a git checkout, under the kill bracket, and
//! what `recover` does with one of them a kill cut short.

use super::argv::GitCommand;
use super::bracket::{Bracket, Intent, Marker, Standpoint};
use super::bring::At;
use super::GitVcs;
use crate::state_file::StateFile;
use crate::vcs::{
    Annotation, CheckoutView, CommitId, Committed, Conclude, Conflict, ConflictKind,
    DerivedContentPolicy, EditKind, Effect, Held, HeldWhy, Hold, Integrated, Integration,
    MergeOrder, On, Operation, Outcome, RawRefName, RecordKey, Recovered, Resumed, Rewrites,
    StoppedKind, VcsError, Why,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The checkout's own note, kept beside the VCS's state while an
/// integration rwv started stands there: which key it records under, and
/// what it needs to read what it rewrote.
pub(crate) const INTEGRATION_FILE: &str = "rwv-integration";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub(super) struct State {
    pub(super) key: RecordKey,
    pub(super) operation: Operation,
    /// The branch it moves; `None` on a detached checkout.
    pub(super) branch: Option<RawRefName>,
    pub(super) start: CommitId,
    pub(super) onto: Option<CommitId>,
    pub(super) from: Option<CommitId>,
    pub(super) sources: Vec<CommitId>,
    pub(super) derived: Option<DerivedContentPolicy>,
    pub(super) conclude: Conclude,
    pub(super) order: Option<MergeOrder>,
    pub(super) message: Option<String>,
    pub(super) cut_short: bool,
    /// The commit the checkout stood on when the integration last stopped.
    pub(super) stood: Option<CommitId>,
    /// What the VCS wrote, verbatim, as the integration last stopped.
    pub(super) vcs_said: String,
}

pub(super) fn read_state(private_dir: &Path) -> Result<Option<State>, VcsError> {
    let path = StateFile::Integration.in_dir(private_dir);
    match path.read() {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| {
            VcsError::unreadable(
                private_dir.to_path_buf(),
                format!("{path} does not read: {e:#}"),
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(VcsError::io(format!("failed to read {path}"), source)),
    }
}

fn write_state(private_dir: &Path, state: &State) -> Result<(), VcsError> {
    let path = StateFile::Integration.in_dir(private_dir);
    let bytes = serde_json::to_vec(state).expect("a state serializes");
    path.publish(&bytes).map_err(|e| {
        VcsError::io(
            format!("failed to write {path}"),
            std::io::Error::other(format!("{e:#}")),
        )
    })
}

fn remove_state(dir: &Path, private_dir: &Path) -> Result<(), VcsError> {
    let path = StateFile::Integration.in_dir(private_dir);
    match path.remove() {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(source) => return Err(VcsError::io(format!("failed to remove {path}"), source)),
    }
    GitVcs::remove_replay_records(dir)
}

/// End what an integration stopped in `dir` left in the checkout's private
/// state, once its VCS operation was canceled.
pub(super) fn forget_canceled(dir: &Path) -> Result<(), VcsError> {
    remove_state(dir, &super::bring::private_dir_of(dir)?)
}

/// End the state an integration keyed `key` left in a checkout of the
/// store at `store` once its record is released, leaving one still stopped
/// there.
pub(super) fn forget_released(store: &Path, key: &RecordKey) -> Result<(), VcsError> {
    for dir in GitVcs::store_view(store)?.checkout_dirs() {
        let Ok(private_dir) = super::bring::private_dir_of(&dir) else {
            continue;
        };
        let ours = read_state(&private_dir)
            .ok()
            .flatten()
            .is_some_and(|state| &state.key == key);
        if ours && GitVcs.mid_op(&dir).is_none() {
            remove_state(&dir, &private_dir)?;
        }
    }
    Ok(())
}

fn refused(dir: &Path, why: Why, now: Option<CheckoutView>) -> VcsError {
    VcsError::Refused {
        repo: dir.to_path_buf(),
        refusal: Box::new(crate::vcs::Refusal {
            why,
            now: now.map(|v| crate::vcs::Now::Checkout(Box::new(v))),
            effect: None,
        }),
    }
}

fn stopped_kind(operation: Operation) -> StoppedKind {
    match operation {
        Operation::Merge => StoppedKind::Merge,
        Operation::Copy => StoppedKind::Copy,
        _ => StoppedKind::Replay,
    }
}

fn tip_of(dir: &Path, branch: Option<&RawRefName>) -> Result<Option<CommitId>, VcsError> {
    let spelled = match branch {
        Some(b) => format!("refs/heads/{b}^{{commit}}"),
        None => "HEAD^{commit}".to_owned(),
    };
    Ok(
        GitVcs::run_trimmed(["rev-parse", "--verify", "--quiet", &spelled], dir)
            .ok()
            .and_then(|s| CommitId::parse(&s).ok()),
    )
}

fn effect_of(before: &CheckoutView, state: &State, tip: Option<CommitId>) -> Effect {
    match &state.branch {
        Some(name) if tip.as_ref() != Some(&state.start) => Effect::Many(vec![Effect::Branch {
            name: name.clone(),
            from: before.on.commit().cloned(),
            to: tip,
        }]),
        _ => Effect::Many(Vec::new()),
    }
}

pub(super) fn integrate(
    at: At<'_>,
    seen: &CheckoutView,
    how: Integration,
) -> Result<Integrated, VcsError> {
    let dir = at.dir;
    if seen.interrupted.is_some() {
        return Err(refused(dir, Why::Interrupted, Some(seen.clone())));
    }
    if let Some(busy) = &seen.busy {
        return Err(refused(dir, Why::Busy(busy.by.clone()), Some(seen.clone())));
    }
    if seen.stopped.is_some() {
        return Err(refused(dir, Why::Stopped, Some(seen.clone())));
    }
    let (branch, start) = match &seen.on {
        On::Branch {
            name,
            tip: Some(tip),
        } => (Some(name.clone()), tip.clone()),
        On::Detached { at: tip, .. } => (None, tip.clone()),
        _ => return Err(refused(dir, Why::Moved, Some(seen.clone()))),
    };
    let held: Vec<Held> = seen
        .edits
        .iter()
        .filter(|e| !matches!(e.kind, EditKind::Untracked))
        .map(|e| Held {
            path: e.path.clone(),
            why: HeldWhy::EditedAndMoved,
        })
        .collect();
    if !held.is_empty() {
        return Err(refused(dir, Why::EditsHeld(held), Some(seen.clone())));
    }
    record_finished_outside(dir, at.private_dir)?;
    let (mut bracket, _now) = Bracket::open(
        dir,
        at.private_dir,
        seen,
        || at.view(),
        |seen, now| seen.on == now.on && now.stopped.is_none(),
    )?;
    let key = how.key().clone();
    let mut state = State {
        key: key.clone(),
        operation: Operation::Replay,
        branch: branch.clone(),
        start: start.clone(),
        onto: None,
        from: None,
        sources: Vec::new(),
        derived: None,
        conclude: Conclude::ByVcs,
        order: None,
        message: None,
        cut_short: false,
        vcs_said: String::new(),
        stood: None,
    };
    let intent = match &how {
        Integration::Replay {
            onto,
            from,
            derived,
            ..
        } => {
            state.onto = Some(onto.clone());
            state.from = Some(from.clone());
            state.derived = Some(derived.clone());
            Intent::Replay {
                branch: branch.clone(),
                start: start.clone(),
                onto: onto.clone(),
                from: from.clone(),
            }
        }
        Integration::Merge {
            with,
            order,
            message,
            notes,
            derived,
            conclude,
            ..
        } => {
            state.operation = Operation::Merge;
            state.sources = vec![with.clone()];
            state.derived = Some(derived.clone());
            state.conclude = *conclude;
            state.order = Some(*order);
            state.message = Some(super::with_trailers(message, notes));
            Intent::Merge {
                branch: branch.clone(),
                start: start.clone(),
                with: with.clone(),
            }
        }
        Integration::Copy {
            commits, conclude, ..
        } => {
            state.operation = Operation::Copy;
            state.sources = commits.clone();
            state.conclude = *conclude;
            Intent::Copy {
                branch: branch.clone(),
                start: start.clone(),
                commits: commits.clone(),
            }
        }
    };
    bracket.mark(Marker::new(
        state.operation,
        Some(key),
        Standpoint::of(seen),
        intent,
    ))?;
    crate::test_pause::point("integrate-marked");
    write_state(at.private_dir, &state)?;
    let mut command = super::git_command();
    command.current_dir(dir);
    match &how {
        Integration::Replay {
            onto,
            from,
            derived,
            ..
        } => {
            let empty = match derived.resolution() {
                crate::vcs::DerivedContentResolution::KeepTargetSideKeepingEmpty => "--empty=keep",
                _ => "--empty=drop",
            };
            let (record, todo) = GitVcs::start_replay_record(dir, &start, onto)?;
            command
                .args(super::derived_content_git_args(super::replay_keeps(
                    dir, derived,
                )?))
                .args([
                    "rebase",
                    "--interactive",
                    "--force-rebase",
                    "--no-keep-empty",
                    empty,
                ])
                .args(["--exec".to_owned(), record])
                .args(test_kill_lines(dir, Operation::Replay)?)
                .args(["--onto", onto.as_str(), from.as_str()])
                .env("GIT_SEQUENCE_EDITOR", &todo);
        }
        Integration::Merge {
            with,
            order,
            derived,
            conclude,
            ..
        } => {
            command.args(merge_held_args(dir, derived, &start, with)?);
            let message = state.message.clone().unwrap_or_default();
            match order {
                MergeOrder::HeadFirst => {
                    command.args(["merge", "--no-ff", "--no-edit", "-m", &message]);
                    if *conclude == Conclude::ByCore {
                        command.args(["--no-commit"]);
                    }
                    command.args([with.as_str()]);
                }
                MergeOrder::IncomingFirst => {
                    command.args([
                        "merge",
                        "--no-ff",
                        "--no-commit",
                        "--no-edit",
                        with.as_str(),
                    ]);
                }
            }
        }
        Integration::Copy {
            commits, mainline, ..
        } => {
            if state.conclude == Conclude::ByCore {
                command.args(super::lock_driver_held_args());
            }
            command.args(["cherry-pick", "-x", "--allow-empty-message"]);
            if state.conclude == Conclude::ByCore {
                command.args(["--no-commit"]);
            }
            if let Some(n) = mainline {
                command.args(["-m".to_owned(), n.to_string()]);
            }
            command.args(
                commits
                    .iter()
                    .map(|c| c.as_str().to_owned())
                    .collect::<Vec<_>>(),
            );
        }
    }
    command.env("GIT_EDITOR", "true");
    let out = bracket.run(command, None)?;
    crate::test_pause::point("integrate-ran");
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    if ended_cut_short(at, &out)? {
        return Err(bracket.failed(Vec::new(), said));
    }
    if let (Integration::Copy { commits, .. }, Conclude::ByCore) = (&how, state.conclude) {
        if let Some(last) = commits.last() {
            GitVcs::run(["update-ref", "CHERRY_PICK_HEAD", last.as_str()], dir)?;
        }
    }
    conclude_step(at, bracket, seen, state, out.status.success(), said)
}

fn merge_held_args(
    dir: &Path,
    derived: &DerivedContentPolicy,
    ours: &CommitId,
    theirs: &CommitId,
) -> Result<Vec<String>, VcsError> {
    Ok(match super::merge_keeps(dir, derived, ours, theirs)? {
        None => super::lock_driver_held_args().to_vec(),
        kept => super::derived_content_git_args(kept),
    })
}

/// The file a test build's kill line writes, under the checkout's git dir,
/// to have the VCS process running it killed.
const TEST_KILL_MARKER: &str = "rwv-test-kill";

/// Test builds only: where the kill line of `RWV_TEST_KILL_VCS` asks for the
/// VCS process running in `dir` to be killed, when that variable is set.
pub(super) fn test_kill_marker(dir: &Path) -> Option<PathBuf> {
    if !cfg!(feature = "test-pause") || std::env::var_os("RWV_TEST_KILL_VCS").is_none() {
        return None;
    }
    GitVcs::git_path_spelled(dir, TEST_KILL_MARKER)
        .ok()
        .map(crate::path_spelling::printed_path)
}

/// Test builds only: the `--exec` line `RWV_TEST_KILL_VCS=<op>:between:<k>`
/// names, which kills the rebase after its k-th pick; `<op>:window:<k>`
/// leaves the k-th pick's record line in git's done list with its pair
/// unwritten, as a kill after git moved that line and before it ran does.
/// Shell builtins alone, as the record line is: the line writes the kill
/// marker and waits, and the bracket running git kills it from outside, as
/// anything else that kills the VCS process would.
fn test_kill_lines(dir: &Path, operation: Operation) -> Result<Vec<String>, VcsError> {
    if !cfg!(feature = "test-pause") || operation != Operation::Replay {
        return Ok(Vec::new());
    }
    let Ok(spec) = std::env::var("RWV_TEST_KILL_VCS") else {
        return Ok(Vec::new());
    };
    let mut parts = spec.split(':');
    let (Some("replay"), Some(mode), Some(k)) = (parts.next(), parts.next(), parts.next()) else {
        return Ok(Vec::new());
    };
    if k.parse::<u32>().is_err() {
        return Ok(Vec::new());
    }
    let done = super::replay::quoted(&GitVcs::git_path_spelled(dir, "rebase-merge/done")?);
    let marker = super::replay::quoted(&GitVcs::git_path_spelled(dir, TEST_KILL_MARKER)?);
    let own = super::replay::OWN_EXEC;
    let picks_done = format!(
        "{own} n=0; while IFS= read -r l || [ -n \"$l\" ]; do case $l in exec*) n=$((n + 1));; \
         esac; done < {done}"
    );
    let killed = format!("printf k > {marker}; while [ -e {marker} ]; do :; done");
    Ok(match mode {
        "between" => vec![
            "--exec".to_owned(),
            format!("{picks_done}; if [ $((n / 2)) -eq {k} ]; then {killed}; fi; :"),
        ],
        "window" => {
            let git_dir =
                super::replay::quoted(&super::topology::of(dir)?.git_dir.to_string_lossy());
            vec![
                "--exec".to_owned(),
                format!(
                    "{picks_done}; if [ $((n / 2)) -eq {k} ]; then \
                     for f in {git_dir}/{prefix}*; do case $f in *.todo) ;; *) \
                     set --; while IFS= read -r l || [ -n \"$l\" ]; do set -- \"$@\" \"$l\"; \
                     done < \"$f\"; c=$#; i=0; for x; do i=$((i + 1)); \
                     [ $i -lt $c ] && printf '%s\\n' \"$x\"; done > \"$f\";; esac; done; \
                     {killed}; fi; :",
                    prefix = super::replay::RECORD_PREFIX,
                ),
            ]
        }
        _ => Vec::new(),
    })
}

/// R then U of an integrate or a resume, once the VCS process exited.
fn conclude_step(
    at: At<'_>,
    bracket: Bracket,
    before: &CheckoutView,
    mut state: State,
    ok: bool,
    said: String,
) -> Result<Integrated, VcsError> {
    let dir = at.dir;
    let skipped = skip_empty_copies(at, &state)?;
    let now = at.view()?;
    if let Some(stopped) = &now.stopped {
        if let Some(mut next) = refused_copy(at, &state, &now)? {
            state.vcs_said = said;
            if std::mem::take(&mut next.is_untied) {
                state.stood = None;
            }
            write_state(at.private_dir, &state)?;
            super::bring::write_stop(dir, &state.key, stopped.kind, false, &state.start, false)?;
            crate::test_pause::point("integrate-recorded");
            bracket.unmark()?;
            let effect = effect_of(before, &state, tip_of(dir, state.branch.as_ref())?);
            return at_refused_copy(at, &state, &next, effect);
        }
        let conflicts = conflicts_of(dir, &now)?;
        if ok
            && conflicts.is_empty()
            && state.conclude == Conclude::ByCore
            && stopped.kind != StoppedKind::Replay
        {
            state.cut_short = false;
            write_state(at.private_dir, &state)?;
            super::bring::write_stop(
                dir,
                &state.key,
                StoppedKind::Merge,
                false,
                &state.start,
                true,
            )?;
            crate::test_pause::point("integrate-recorded");
            bracket.unmark()?;
            let view = at.view()?;
            let effect = effect_of(before, &state, tip_of(dir, state.branch.as_ref())?);
            return Ok(Integrated::Composed { view, effect });
        }
        if conflicts.is_empty()
            && state.operation == Operation::Merge
            && state.order == Some(MergeOrder::IncomingFirst)
        {
            let mut bracket = bracket;
            let message = state.message.clone().unwrap_or_default();
            let id = commit_standing(dir, &mut bracket, &state, message)?;
            GitVcs::run(["merge", "--quit"], dir).ok();
            return done(at, bracket, before, &state, id);
        }
        state.cut_short = false;
        state.stood = now.on.commit().cloned();
        let mut recorded = state.clone();
        recorded.vcs_said = said;
        write_state(at.private_dir, &recorded)?;
        super::bring::write_stop(dir, &state.key, stopped.kind, false, &state.start, false)?;
        crate::test_pause::point("integrate-recorded");
        bracket.unmark()?;
        let view = at.view()?;
        let effect = effect_of(before, &state, tip_of(dir, state.branch.as_ref())?);
        return Ok(Integrated::Stopped {
            view,
            effect,
            conflicts,
            vcs_said: recorded.vcs_said,
        });
    }
    let tip = tip_of(dir, state.branch.as_ref())?;
    let on_it = match &state.branch {
        Some(b) => now.on.branch() == Some(b),
        None => matches!(now.on, On::Detached { .. }),
    };
    if !ok && !skipped && on_it && tip.as_ref() == Some(&state.start) {
        remove_state(dir, at.private_dir)?;
        let mut bracket = bracket;
        bracket.withdraw()?;
        return Err(VcsError::command_failed(
            vec![match state.operation {
                Operation::Replay => "rebase",
                Operation::Merge => "merge",
                _ => "cherry-pick",
            }
            .to_owned()],
            dir,
            said,
        ));
    }
    let Some(tip) = tip.filter(|_| on_it) else {
        let now = at.view()?;
        return Err(bracket.refuse(Why::Moved, now));
    };
    if tip == state.start
        && state.operation == Operation::Merge
        && state.order == Some(MergeOrder::IncomingFirst)
    {
        let mut bracket = bracket;
        let message = state.message.clone().unwrap_or_default();
        let id = commit_standing(dir, &mut bracket, &state, message)?;
        return done(at, bracket, before, &state, id);
    }
    done(at, bracket, before, &state, tip)
}

fn done(
    at: At<'_>,
    bracket: Bracket,
    before: &CheckoutView,
    state: &State,
    tip: CommitId,
) -> Result<Integrated, VcsError> {
    let outcome = finished_outcome(at.dir, state, &tip)?;
    super::bring::write_record(at.dir, &state.key, &outcome)?;
    crate::test_pause::point("integrate-recorded");
    remove_state(at.dir, at.private_dir)?;
    bracket.unmark()?;
    let view = at.view()?;
    let effect = effect_of(before, state, Some(tip));
    Ok(Integrated::Done { view, effect })
}

/// A commit that has no copy, and that `git cherry-pick --continue` passes over.
struct PassedOver {
    commit: CommitId,
    /// It stopped, and the operator's own git took `CHERRY_PICK_HEAD` away;
    /// otherwise git refused to begin it.
    is_untied: bool,
    /// `HEAD` is no longer where git left it, by a commit not known for a copy.
    is_moved: bool,
}

/// The author, whom and whose time a copy keeps whatever its message says, and
/// the subject.
fn authored(dir: &Path, c: &CommitId) -> Result<[String; 2], VcsError> {
    let read = |format| GitVcs::run(["log", "-1", "--date=raw", format, c.as_str()], dir);
    Ok([read("--format=%an <%ae> %ad")?, read("--format=%s")?])
}

fn refused_copy(
    at: At<'_>,
    state: &State,
    now: &CheckoutView,
) -> Result<Option<PassedOver>, VcsError> {
    let is_before_one = now.stopped.as_ref().is_some_and(|s| s.at.is_none());
    if state.operation != Operation::Copy || state.conclude == Conclude::ByCore || !is_before_one {
        return Ok(None);
    }
    let (left_at, next) = GitVcs::sequence_left(at.dir, at.private_dir)?;
    let is_untied = state.stood.is_some() && state.stood == left_at;
    let is_moved = now.on.commit() != left_at.as_ref();
    // The operator committed the stop.
    if is_untied && is_moved {
        return Ok(None);
    }
    let Some(next) = next else { return Ok(None) };
    let copies = copies_made(at.dir, state)?;
    let mut is_copied = copies.iter().any(|(of, _)| of == &next);
    if let (false, Some(left_at), Some(tip)) = (is_copied, &left_at, now.on.commit()) {
        let since = commits_between(at.dir, left_at, tip)?;
        let [author, subject] = authored(at.dir, &next)?;
        for made in commits_between(at.dir, &state.start, tip)? {
            let [by, says] = authored(at.dir, &made)?;
            let is_of_another = copies.iter().any(|(_, copy)| *copy == made);
            let is_alike = by == author && (says == subject || since.contains(&made));
            is_copied |= is_alike && !is_of_another;
        }
    }
    Ok((!is_copied).then_some(PassedOver {
        commit: next,
        is_untied,
        is_moved,
    }))
}

/// Each commit `state`'s copy made so far, after the one it is a copy of.
fn copies_made(dir: &Path, state: &State) -> Result<Vec<(CommitId, CommitId)>, VcsError> {
    let Some(tip) = tip_of(dir, state.branch.as_ref())? else {
        return Ok(Vec::new());
    };
    let mut copies = Vec::new();
    for made in commits_between(dir, &state.start, &tip)? {
        if let Some(of) = copied_from(dir, &made)? {
            copies.push((of, made));
        }
    }
    Ok(copies)
}

fn at_refused_copy(
    at: At<'_>,
    state: &State,
    next: &PassedOver,
    effect: Effect,
) -> Result<Integrated, VcsError> {
    let view = at.view()?;
    let dir = crate::workspace::quoted(at.dir);
    let paths = |args: &[&str], of: &CommitId, among: &[String]| -> Result<Vec<String>, VcsError> {
        let among = among.iter().map(String::as_str);
        let args = args.iter().copied().chain([of.as_str(), "--"]).chain(among);
        let found = GitVcs::run(args.collect::<Vec<_>>(), at.dir)?;
        let found = found.split('\0').filter(|f| !f.is_empty());
        Ok(found.map(str::to_owned).collect())
    };
    let changed = ["diff-tree", "--no-commit-id", "--name-only", "-r", "-z"];
    let listed = |files: &[String]| {
        let files = files.iter().map(Path::new).map(crate::workspace::quoted);
        files.collect::<Vec<_>>().join(" ")
    };
    let of = next.commit.short();
    let mut said = match (next.is_untied, next.is_moved) {
        (true, _) => format!(
            "{of} is not copied, and git would go on without it: a `git reset` or `git stash` \
             since the stop took from git which commit it had stopped at, or a file was in its \
             way after a `git cherry-pick --skip`. `git -C {dir} cherry-pick --skip` and then \
             `--continue` leave it out on purpose, and what is staged with it"
        ),
        (false, true) => format!(
            "git did not begin to copy {of}, or you committed it yourself: no copy of it is \
             recorded. If you did, this and then rwv's own `--continue` go on from your \
             commit:\n  git -C {dir} cherry-pick --continue"
        ),
        (false, false) => format!("git did not begin to copy {of}"),
    };
    let is_seen = !next.is_untied && !next.is_moved;
    if let Some(why) = crate::vcs::said_beside(&state.vcs_said).filter(|_| is_seen) {
        said.push_str(&format!(":\n{why}"));
    }
    let mut edited = paths(&changed, &next.commit, &[])?;
    edited.retain(|file| view.edits.iter().any(|e| e.path == *file));
    if !is_seen && !edited.is_empty() {
        said += &format!("\n{of} changes what has edits here: {}", listed(&edited));
    }
    for (of, made) in copies_made(at.dir, state)? {
        let short = made.short();
        said.push_str(&format!("\n{} is copied, as {short}", of.short()));
        let mut files = paths(&changed, &of, &[])?;
        files.extend(paths(&changed, &made, &[])?);
        files.sort();
        files.dedup();
        if state.stood.is_none() || files.is_empty() {
            continue;
        }
        let there = paths(&["ls-tree", "-r", "-z", "--name-only"], &made, &files)?;
        let (stand, gone): (Vec<_>, Vec<_>) = files.into_iter().partition(|f| there.contains(f));
        said.push_str("; where it stops again, this brings your answer back:");
        if !gone.is_empty() {
            said += &format!("\n  git -C {dir} rm --ignore-unmatch -- {}", listed(&gone));
        }
        if !stand.is_empty() {
            said += &format!("\n  git -C {dir} checkout {short} -- {}", listed(&stand));
        }
    }
    Ok(Integrated::Stopped {
        view,
        effect,
        conflicts: Vec::new(),
        vcs_said: said,
    })
}

/// A copy git stopped because its result holds no change is skipped: the
/// record reads it as dropped. One git refused to begin leaves the same index,
/// and no `CHERRY_PICK_HEAD`.
fn skip_empty_copies(at: At<'_>, state: &State) -> Result<bool, VcsError> {
    let mut skipped = false;
    if state.operation != Operation::Copy || state.conclude == Conclude::ByCore {
        return Ok(skipped);
    }
    for _ in 0..=state.sources.len() {
        let now = at.view()?;
        let empty = now
            .stopped
            .as_ref()
            .is_some_and(|s| s.kind == StoppedKind::Copy && s.at.is_some())
            && conflicts_of(at.dir, &now)?.is_empty()
            && GitVcs::index_matches_head(at.dir)?;
        if !empty {
            break;
        }
        let mut command = super::git_command();
        command
            .current_dir(at.dir)
            .args(["cherry-pick", "--skip"])
            .env("GIT_EDITOR", "true");
        command.output().map_err(|source| {
            VcsError::io("failed to run git cherry-pick --skip".to_owned(), source)
        })?;
        skipped = true;
    }
    Ok(skipped)
}

/// The outcome of an integration whose VCS operation is gone and whose
/// pointer stands at `tip`.
fn finished_outcome(dir: &Path, state: &State, tip: &CommitId) -> Result<Outcome, VcsError> {
    let (rewrites, derived_resolved) = match state.operation {
        Operation::Replay => {
            let onto = state.onto.clone().expect("a replay names its onto");
            let from = state.from.clone().expect("a replay names its from");
            let rewrites = match GitVcs::recorded_replay(dir, &from, &state.start, &onto, tip)? {
                Some(r) => Rewrites {
                    map: r.images,
                    written: r.written,
                    superseded: Vec::new(),
                    complete: true,
                },
                None => Rewrites {
                    map: Vec::new(),
                    written: commits_between(dir, &onto, tip)?,
                    superseded: Vec::new(),
                    complete: false,
                },
            };
            let forked_at =
                GitVcs::run_trimmed(["merge-base", from.as_str(), state.start.as_str()], dir)
                    .ok()
                    .and_then(|id| CommitId::parse(&id).ok())
                    .unwrap_or_else(|| from.clone());
            let derived = GitVcs::dropped_derived(dir, &forked_at, &state.start, tip)?;
            (rewrites, derived)
        }
        Operation::Merge if tip == &state.start => (
            Rewrites {
                map: Vec::new(),
                written: Vec::new(),
                superseded: Vec::new(),
                complete: true,
            },
            Vec::new(),
        ),
        Operation::Merge => {
            let parents = parents_of(dir, tip)?;
            let with = state
                .sources
                .first()
                .cloned()
                .expect("a merge names its with");
            let expected = match state.order {
                Some(MergeOrder::IncomingFirst) => vec![with, state.start.clone()],
                _ => vec![state.start.clone(), with],
            };
            (
                Rewrites {
                    map: Vec::new(),
                    written: vec![tip.clone()],
                    superseded: Vec::new(),
                    complete: parents == expected,
                },
                Vec::new(),
            )
        }
        _ => {
            let written = commits_between(dir, &state.start, tip)?;
            let mut map = Vec::new();
            let mut claimed = 0;
            for source in &state.sources {
                let copy = written
                    .iter()
                    .find(|w| copied_from(dir, w).ok().flatten().as_ref() == Some(source))
                    .cloned();
                claimed += usize::from(copy.is_some());
                map.push((source.clone(), copy));
            }
            let complete = claimed == written.len();
            (
                Rewrites {
                    map,
                    written,
                    superseded: Vec::new(),
                    complete,
                },
                Vec::new(),
            )
        }
    };
    Ok(Outcome::Integrated {
        tip: tip.clone(),
        rewrites,
        derived_resolved,
    })
}

fn commits_between(dir: &Path, from: &CommitId, to: &CommitId) -> Result<Vec<CommitId>, VcsError> {
    let range = format!("{}..{}", from.as_str(), to.as_str());
    GitVcs::run(["rev-list", "--reverse", "--topo-order", &range], dir)?
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            CommitId::parse(l.trim()).map_err(|_| {
                VcsError::unreadable(dir.to_path_buf(), format!("rev-list printed {l}"))
            })
        })
        .collect()
}

fn parents_of(dir: &Path, c: &CommitId) -> Result<Vec<CommitId>, VcsError> {
    Ok(
        GitVcs::run_trimmed(["rev-list", "--parents", "-n", "1", c.as_str()], dir)?
            .split_whitespace()
            .skip(1)
            .filter_map(|p| CommitId::parse(p).ok())
            .collect(),
    )
}

fn copied_from(dir: &Path, c: &CommitId) -> Result<Option<CommitId>, VcsError> {
    let body = GitVcs::run(["log", "-1", "--format=%B", c.as_str()], dir)?;
    Ok(body.lines().rev().find_map(|l| {
        l.trim()
            .strip_prefix("(cherry picked from commit ")
            .and_then(|r| r.strip_suffix(')'))
            .and_then(|id| CommitId::parse(id).ok())
    }))
}

/// Whether the VCS process ended inside a step rather than at a stop: killed
/// by a signal, or ended unsuccessfully with its operation standing and none
/// of the marks a stop leaves (a conflict, standing or resolved by a recorded
/// resolution; for a replay, a stop its plan makes; for a copy, a commit with
/// nothing left to copy). An exit status alone cannot tell a stop from a
/// kill where a killed process exits with a code, as on Windows.
fn ended_cut_short(at: At<'_>, out: &std::process::Output) -> Result<bool, VcsError> {
    if out.status.code().is_none() {
        return Ok(true);
    }
    if out.status.success() {
        return Ok(false);
    }
    let now = at.view()?;
    let Some(stopped) = &now.stopped else {
        return Ok(false);
    };
    if !conflicts_of(at.dir, &now)?.is_empty() || conflicts_resolved_by_rerere(at.dir)? {
        return Ok(false);
    }
    Ok(match stopped.kind {
        StoppedKind::Replay => !replay_stopped_by_its_plan(at.dir)?,
        StoppedKind::Copy => !copy_stopped_empty(at.dir)?,
        _ => true,
    })
}

/// Whether the merge or copy standing at `dir` met conflicts that a recorded
/// resolution then resolved, leaving nothing unmerged: git lists them under
/// a `Conflicts:` comment in the message it prepared.
fn conflicts_resolved_by_rerere(dir: &Path) -> Result<bool, VcsError> {
    let message = GitVcs::run_trimmed(
        [
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "MERGE_MSG",
        ],
        dir,
    )
    .map(crate::path_spelling::printed_path)?;
    Ok(std::fs::read_to_string(message).is_ok_and(|text| {
        text.lines().any(|line| {
            let mut chars = line.chars();
            chars.next().is_some_and(|c| !c.is_alphanumeric()) && chars.as_str() == " Conflicts:"
        })
    }))
}

/// Whether the copy standing at `dir` stopped at a commit whose changes the
/// tip already holds, or before one git refused to begin: nothing is marked
/// for the next commit.
fn copy_stopped_empty(dir: &Path) -> Result<bool, VcsError> {
    let mut command = super::git_command();
    command
        .args(["diff", "--cached", "--quiet", "HEAD", "--"])
        .current_dir(dir);
    let out = command
        .output()
        .map_err(|source| VcsError::io(format!("failed to read {}", dir.display()), source))?;
    Ok(out.status.success())
}

/// Whether the rebase standing at `dir` stopped where its plan stops: at a
/// commit it was told to edit or could not apply (`stopped-sha`), at a step
/// it put back to run again, at a `break`, or at an `exec` of the operator's
/// that failed. A step rwv's own `exec` lines took is none of these.
fn replay_stopped_by_its_plan(dir: &Path) -> Result<bool, VcsError> {
    let state = |name: &str| -> Result<PathBuf, VcsError> {
        GitVcs::run_trimmed(
            [
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                &format!("rebase-merge/{name}"),
            ],
            dir,
        )
        .map(crate::path_spelling::printed_path)
    };
    if state("stopped-sha")?.exists() {
        return Ok(true);
    }
    let step = |text: String, last: bool| {
        let mut steps = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if last {
            steps.pop()
        } else {
            steps.into_iter().next()
        }
    };
    let done = step(
        std::fs::read_to_string(state("done")?).unwrap_or_default(),
        true,
    );
    let next = step(
        std::fs::read_to_string(state("git-rebase-todo")?).unwrap_or_default(),
        false,
    );
    let Some(done) = done else {
        return Ok(false);
    };
    if next.as_deref() == Some(done.as_str()) {
        return Ok(true);
    }
    let (word, rest) = done.split_once(' ').unwrap_or((done.as_str(), ""));
    Ok(match word {
        "break" | "b" => true,
        "exec" | "x" => !rest.trim_start().starts_with(super::replay::OWN_EXEC),
        _ => false,
    })
}

/// The conflicts standing in `now`, sides in rwv's terms: `yours` the
/// branch's, `incoming` what is taken in. A rebase's stages are the other
/// way round, and are turned.
fn conflicts_of(dir: &Path, now: &CheckoutView) -> Result<Vec<Conflict>, VcsError> {
    let replaying = now
        .stopped
        .as_ref()
        .is_some_and(|s| s.kind == StoppedKind::Replay);
    let staged = GitVcs::run(["ls-files", "-u", "-z"], dir)?;
    let mut stages: std::collections::BTreeMap<String, [Option<String>; 3]> = Default::default();
    for entry in staged.split('\0').filter(|e| !e.is_empty()) {
        let Some((meta, path)) = entry.split_once('\t') else {
            continue;
        };
        let mut words = meta.split_whitespace();
        let (_, blob, stage) = (words.next(), words.next(), words.next());
        if let (Some(blob), Some(Ok(n @ 1..=3))) = (blob, stage.map(str::parse::<usize>)) {
            stages.entry(path.to_owned()).or_default()[n - 1] = Some(blob.to_owned());
        }
    }
    now.edits
        .iter()
        .filter_map(|e| match &e.kind {
            EditKind::Unresolved(kind) => Some((e.path.clone(), kind.clone())),
            _ => None,
        })
        .map(|(path, kind): (String, ConflictKind)| {
            let [base, two, three] = stages.remove(&path).unwrap_or_default();
            let (yours, incoming) = if replaying {
                (three, two)
            } else {
                (two, three)
            };
            GitVcs.conflict_read(dir, path, kind, [base, yours, incoming])
        })
        .collect()
}

pub(super) fn resume(at: At<'_>, seen: &CheckoutView) -> Result<Resumed, VcsError> {
    let dir = at.dir;
    let Some(stopped) = &seen.stopped else {
        return Err(refused(dir, Why::Moved, Some(seen.clone())));
    };
    if seen.interrupted.is_some() {
        return Err(refused(dir, Why::Interrupted, Some(seen.clone())));
    }
    if let Some(busy) = &seen.busy {
        return Err(refused(dir, Why::Busy(busy.by.clone()), Some(seen.clone())));
    }
    if stopped.kind == StoppedKind::Carry {
        return match stopped.hold {
            Some(Hold::SetBack) | None => Err(refused(dir, Why::Unsupported, Some(seen.clone()))),
            Some(_) => super::bring::resume_carry(at, seen).map(Resumed::Carry),
        };
    }
    let Some(state) =
        read_state(at.private_dir)?.filter(|s| stopped_kind(s.operation) == stopped.kind)
    else {
        return Err(refused(dir, Why::Unsupported, Some(seen.clone())));
    };
    if let Some(next) = refused_copy(at, &state, seen)? {
        let effect = Effect::Many(Vec::new());
        return at_refused_copy(at, &state, &next, effect).map(Resumed::Integration);
    }
    let conflicts = conflicts_of(dir, seen)?;
    if !conflicts.is_empty() {
        return Ok(Resumed::Integration(Integrated::Stopped {
            view: seen.clone(),
            effect: Effect::Many(Vec::new()),
            conflicts,
            vcs_said: state.vcs_said.clone(),
        }));
    }
    if state.conclude == Conclude::ByCore {
        super::bring::write_stop(dir, &state.key, stopped.kind, false, &state.start, true)?;
        return Ok(Resumed::Integration(Integrated::Composed {
            view: seen.clone(),
            effect: Effect::Many(Vec::new()),
        }));
    }
    let (mut bracket, _now) = Bracket::open(
        dir,
        at.private_dir,
        seen,
        || at.view(),
        |seen, now| {
            seen.on == now.on
                && seen.stopped.as_ref().map(|s| s.kind) == now.stopped.as_ref().map(|s| s.kind)
        },
    )?;
    bracket.mark(Marker::new(
        Operation::Resume,
        Some(state.key.clone()),
        Standpoint::of(seen),
        Intent::Resume {
            branch: state.branch.clone(),
            start: state.start.clone(),
            kind: state.operation,
        },
    ))?;
    crate::test_pause::point("resume-marked");
    if state.operation == Operation::Merge && state.order == Some(MergeOrder::IncomingFirst) {
        let message = state.message.clone().unwrap_or_default();
        let id = commit_standing(dir, &mut bracket, &state, message)?;
        crate::test_pause::point("resume-ran");
        GitVcs::run(["merge", "--quit"], dir).ok();
        return done(at, bracket, seen, &state, id).map(Resumed::Integration);
    }
    let out = bracket.run(continue_command(at, &state)?, None)?;
    crate::test_pause::point("resume-ran");
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    if ended_cut_short(at, &out)? {
        return Err(bracket.failed(Vec::new(), said));
    }
    let before = at.view()?;
    conclude_step(at, bracket, &before, state, true, said).map(Resumed::Integration)
}

fn continue_command(at: At<'_>, state: &State) -> Result<GitCommand, VcsError> {
    let mut command = super::git_command();
    command.current_dir(at.dir).env("GIT_EDITOR", "true");
    match state.operation {
        Operation::Replay => {
            command
                .args(super::derived_content_git_args(super::replay_keeps(
                    at.dir,
                    state.derived.as_ref().expect("a replay keeps its policy"),
                )?))
                .args(["rebase", "--continue"]);
        }
        Operation::Merge => {
            command.args(["merge", "--continue"]);
        }
        _ if at.private_dir.join("CHERRY_PICK_HEAD").exists()
            && GitVcs::index_matches_head(at.dir)? =>
        {
            command.args(["cherry-pick", "--skip"]);
        }
        _ => {
            command.args(["cherry-pick", "--continue"]);
        }
    }
    Ok(command)
}

/// `commit(.., CommitWhat::Composed, .., key)`: conclude the merge or copy
/// a `Conclude::ByCore` integration left under `key`, with what stands in
/// the next-commit record.
pub(super) fn conclude(
    at: At<'_>,
    seen: &CheckoutView,
    message: &str,
    notes: &[Annotation],
    key: Option<&RecordKey>,
) -> Result<Committed, VcsError> {
    let dir = at.dir;
    let state = read_state(at.private_dir)?;
    let composed = state.as_ref().filter(|s| {
        s.conclude == Conclude::ByCore
            && Some(&s.key) == key
            && seen
                .stopped
                .as_ref()
                .is_some_and(|st| st.kind == stopped_kind(s.operation))
    });
    let Some(state) = composed.cloned() else {
        return Err(refused(dir, Why::Stopped, Some(seen.clone())));
    };
    let (mut bracket, _now) = Bracket::open(
        dir,
        at.private_dir,
        seen,
        || at.view(),
        |seen, now| seen.on == now.on && seen.stopped == now.stopped,
    )?;
    bracket.mark(Marker::new(
        Operation::Resume,
        Some(state.key.clone()),
        Standpoint::of(seen),
        Intent::Resume {
            branch: state.branch.clone(),
            start: state.start.clone(),
            kind: state.operation,
        },
    ))?;
    crate::test_pause::point("resume-marked");
    let staged = GitVcs::run_trimmed(["write-tree"], dir)?;
    let start_tree = GitVcs::run_trimmed(
        ["rev-parse", &format!("{}^{{tree}}", state.start.as_str())],
        dir,
    )?;
    if state.operation == Operation::Copy && staged == start_tree {
        crate::test_pause::point("resume-ran");
        GitVcs::run(["cherry-pick", "--quit"], dir).ok();
        GitVcs::run(["update-ref", "-d", "CHERRY_PICK_HEAD"], dir).ok();
        let outcome = Outcome::Integrated {
            tip: state.start.clone(),
            rewrites: Rewrites {
                map: state.sources.iter().map(|s| (s.clone(), None)).collect(),
                written: Vec::new(),
                superseded: Vec::new(),
                complete: true,
            },
            derived_resolved: Vec::new(),
        };
        super::bring::write_record(dir, &state.key, &outcome)?;
        remove_state(dir, at.private_dir)?;
        bracket.unmark()?;
        let view = at.view()?;
        return Ok(Committed {
            id: None,
            view,
            effect: Effect::Many(Vec::new()),
        });
    }
    let message = super::with_trailers(message, notes);
    let id = commit_standing(dir, &mut bracket, &state, message)?;
    crate::test_pause::point("resume-ran");
    GitVcs::run(["merge", "--quit"], dir).ok();
    GitVcs::run(["cherry-pick", "--quit"], dir).ok();
    let outcome = finished_outcome(dir, &state, &id)?;
    super::bring::write_record(dir, &state.key, &outcome)?;
    remove_state(dir, at.private_dir)?;
    bracket.unmark()?;
    let view = at.view()?;
    let effect = effect_of(seen, &state, Some(id.clone()));
    Ok(Committed {
        id: Some(id),
        view,
        effect,
    })
}

/// Commit what stands in the next-commit record as the merge or copy
/// `state` began, with its parents in their order, and move the pointer to
/// it from where the integration began.
fn commit_standing(
    dir: &Path,
    bracket: &mut Bracket,
    state: &State,
    message: String,
) -> Result<CommitId, VcsError> {
    let tree = GitVcs::run_trimmed(["write-tree"], dir)?;
    let parents: Vec<CommitId> = match (state.operation, state.order) {
        (Operation::Merge, Some(MergeOrder::IncomingFirst)) => {
            vec![state.sources[0].clone(), state.start.clone()]
        }
        (Operation::Merge, _) => vec![state.start.clone(), state.sources[0].clone()],
        _ => vec![state.start.clone()],
    };
    let mut args = vec!["commit-tree".to_owned(), tree];
    for p in &parents {
        args.extend(["-p".to_owned(), p.as_str().to_owned()]);
    }
    args.extend(["-m".to_owned(), message]);
    let mut command = super::git_command();
    command.current_dir(dir).args(args);
    let out = bracket.run(command, None)?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        return Err(VcsError::command_failed(
            vec!["commit".to_owned()],
            dir,
            said,
        ));
    }
    let id = CommitId::parse(String::from_utf8_lossy(&out.stdout).trim()).map_err(|_| {
        VcsError::unreadable(
            dir.to_path_buf(),
            "commit-tree printed no commit".to_owned(),
        )
    })?;
    let mut finish = super::git_command();
    finish.current_dir(dir);
    match &state.branch {
        Some(b) => finish.args([
            "update-ref",
            "-m",
            "rwv: concluded",
            &format!("refs/heads/{b}"),
            id.as_str(),
            state.start.as_str(),
        ]),
        None => finish.args([
            "update-ref",
            "--no-deref",
            "-m",
            "rwv: concluded",
            "HEAD",
            id.as_str(),
            state.start.as_str(),
        ]),
    };
    let out = bracket.run(finish, None)?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        return Err(VcsError::command_failed(
            vec!["commit".to_owned()],
            dir,
            said,
        ));
    }
    Ok(id)
}

/// Whether `seen` stands in a `Conclude::ByCore` integration's composed
/// result, which only `CommitWhat::Composed` concludes.
pub(super) fn composed_stands(at: At<'_>, seen: &CheckoutView) -> Result<bool, VcsError> {
    Ok(seen.stopped.is_some()
        && read_state(at.private_dir)?.is_some_and(|s| s.conclude == Conclude::ByCore))
}

/// `recover(Resolve)` of an interrupted integrate or resume: a VCS
/// operation still standing is recorded as a stop, cut short where no
/// conflict stands, and never continued; one gone is finished or, at its
/// start, nothing.
pub(super) fn resolve(
    at: At<'_>,
    bracket: Bracket,
    marker: &Marker,
) -> Result<Recovered, VcsError> {
    let dir = at.dir;
    let (branch, start) = match &marker.intent {
        Intent::Replay { branch, start, .. }
        | Intent::Merge { branch, start, .. }
        | Intent::Copy { branch, start, .. }
        | Intent::Resume { branch, start, .. } => (branch.clone(), start.clone()),
        Intent::Restore {
            branch,
            to,
            savepoint,
            kept,
            ..
        } => {
            return super::restore::resolve(
                dir,
                bracket,
                marker,
                (branch.as_ref(), to, savepoint),
                kept.as_ref(),
            );
        }
        _ => unreachable!("resolve is reached only by an integration's intents"),
    };
    let Some(key) = marker.key.clone() else {
        return Err(refused(dir, Why::Moved, None));
    };
    let mut state = match read_state(at.private_dir)? {
        Some(s) => s,
        None => state_from(marker, &key),
    };
    let concluded = marker.operation == Operation::Resume
        && (state.conclude == Conclude::ByCore || state.operation == Operation::Merge)
        && tip_of(dir, branch.as_ref())?.is_some_and(|tip| tip != start);
    if concluded {
        GitVcs::run(["merge", "--quit"], dir).ok();
        GitVcs::run(["cherry-pick", "--quit"], dir).ok();
    }
    let now = at.view()?;
    if let Some(stopped) = &now.stopped {
        let cut = conflicts_of(dir, &now)?.is_empty() && state.conclude == Conclude::ByVcs;
        state.cut_short = cut;
        match refused_copy(at, &state, &now)? {
            Some(_) => state.vcs_said.clear(),
            None => state.stood = now.on.commit().cloned(),
        }
        write_state(at.private_dir, &state)?;
        super::bring::write_stop(dir, &key, stopped.kind, cut, &start, false)?;
        bracket.unmark()?;
        let view = at.view()?;
        return Ok(Recovered::LeftStopped {
            view,
            effect: Effect::Many(Vec::new()),
        });
    }
    let tip = tip_of(dir, branch.as_ref())?;
    let on_it = match &branch {
        Some(b) => now.on.branch() == Some(b),
        None => matches!(now.on, On::Detached { .. }),
    };
    if !on_it {
        return Err(refused(dir, Why::Moved, Some(now)));
    }
    if tip.as_ref() == Some(&start) {
        if marker.operation != Operation::Resume {
            remove_state(dir, at.private_dir)?;
        }
        bracket.unmark()?;
        return Ok(Recovered::NothingWritten { view: at.view()? });
    }
    let Some(tip) = tip else {
        return Err(refused(dir, Why::Moved, Some(now)));
    };
    let outcome = finished_outcome(dir, &state, &tip)?;
    super::bring::write_record(dir, &key, &outcome)?;
    remove_state(dir, at.private_dir)?;
    bracket.unmark()?;
    Ok(Recovered::Finished {
        view: at.view()?,
        effect: Effect::Many(Vec::new()),
        outcome: None,
        kept: Vec::new(),
    })
}

fn state_from(marker: &Marker, key: &RecordKey) -> State {
    let mut state = State {
        key: key.clone(),
        operation: marker.operation,
        branch: None,
        start: marker
            .start
            .tip
            .clone()
            .expect("an integration starts on a commit"),
        onto: None,
        from: None,
        sources: Vec::new(),
        derived: None,
        conclude: Conclude::ByVcs,
        order: None,
        message: None,
        cut_short: false,
        vcs_said: String::new(),
        stood: None,
    };
    match &marker.intent {
        Intent::Replay {
            branch, onto, from, ..
        } => {
            state.branch = branch.clone();
            state.onto = Some(onto.clone());
            state.from = Some(from.clone());
        }
        Intent::Merge { branch, with, .. } => {
            state.branch = branch.clone();
            state.sources = vec![with.clone()];
        }
        Intent::Copy {
            branch, commits, ..
        } => {
            state.branch = branch.clone();
            state.sources = commits.clone();
        }
        _ => {}
    }
    state
}

/// What `record(key)` reads for a stop whose checkout no longer stands in
/// it: the operator finished it with the VCS directly, and the record
/// folds what the VCS's own plan kept recording; or canceled it, which
/// reads as no outcome.
pub(super) fn finished_outside(dir: &Path) -> Result<Option<Outcome>, VcsError> {
    let private_dir = super::bring::private_dir_of(dir)?;
    let Some(state) = read_state(&private_dir)? else {
        return Ok(None);
    };
    if super::view::marker(&private_dir).is_some() {
        return Ok(None);
    }
    match tip_of(dir, state.branch.as_ref())? {
        Some(tip) if tip != state.start => finished_outcome(dir, &state, &tip).map(Some),
        _ => Ok(None),
    }
}

/// [`record_finished_outside`] where that integration ran detached, so its
/// state folds the result from `HEAD`: run before anything moves `HEAD`,
/// which would change what it folds.
pub(super) fn record_detached_finished_outside(
    dir: &Path,
    private_dir: &Path,
) -> Result<(), VcsError> {
    if read_state(private_dir)?.is_some_and(|state| state.branch.is_none()) {
        record_finished_outside(dir, private_dir)?;
    }
    Ok(())
}

/// Write the record of an integration the operator finished with the VCS
/// directly in `dir`, while the state [`finished_outside`] folds it from still
/// stands: the integration starting there replaces that state.
fn record_finished_outside(dir: &Path, private_dir: &Path) -> Result<(), VcsError> {
    let Some(previous) = read_state(private_dir)? else {
        return Ok(());
    };
    if let Some(crate::vcs::OpRecord {
        done: Some(outcome),
        ..
    }) = super::bring::record(dir, &previous.key)?
    {
        super::bring::write_record(dir, &previous.key, &outcome)?;
    }
    Ok(())
}

pub(super) fn write_commit(
    run_in: &Path,
    commit: crate::vcs::NewCommit<'_>,
) -> Result<CommitId, VcsError> {
    use crate::vcs::{Authorship, MessageFrom, TreeFrom};
    let scratch = super::Scratch::take(run_in)?;
    let index = scratch.path("write-commit-index");
    let in_index = |args: &[&str], input: &[u8]| {
        GitVcs::run_bytes_in(args, run_in, input, &[("GIT_INDEX_FILE", index.as_str())])
            .map(|out| String::from_utf8_lossy(&out).trim().to_owned())
    };
    let tree = match commit.tree {
        TreeFrom::Tree(id) => id.as_str().to_owned(),
        TreeFrom::Changed { of, changes } => {
            in_index(&["read-tree", of.as_str()], &[])?;
            let mut info: Vec<u8> = Vec::new();
            for change in changes {
                match &change.content {
                    Some(content) => {
                        let blob = GitVcs::run_with_stdin(
                            ["hash-object", "-w", "--stdin"],
                            run_in,
                            content,
                        )?;
                        info.extend_from_slice(
                            format!("100644 {}\t{}", blob.trim(), change.path).as_bytes(),
                        );
                    }
                    None => {
                        let zero = "0".repeat(of.as_str().len());
                        info.extend_from_slice(format!("0 {zero}\t{}", change.path).as_bytes());
                    }
                }
                info.push(0);
            }
            if !info.is_empty() {
                in_index(&["update-index", "-z", "--index-info"], &info)?;
            }
            in_index(&["write-tree"], &[])?
        }
    };
    let (message, encoding) = match commit.message {
        MessageFrom::New(text) => (text.into_bytes(), "UTF-8".to_owned()),
        MessageFrom::Like { of, key, notes } => {
            let (headers, body) = raw_commit(run_in, &of)?;
            let encoding = headers
                .lines()
                .find_map(|l| l.strip_prefix("encoding "))
                .unwrap_or("UTF-8")
                .to_owned();
            (super::with_trailers_replaced(&body, key, notes), encoding)
        }
    };
    let mut env: Vec<(String, String)> = Vec::new();
    if let Authorship::Of(of) = &commit.authorship {
        let (headers, _) = raw_commit(run_in, of)?;
        let author = headers
            .lines()
            .find_map(|l| l.strip_prefix("author "))
            .and_then(|a| a.rsplit_once("> "))
            .ok_or_else(|| {
                VcsError::unreadable(
                    run_in.to_path_buf(),
                    format!("{of} has an unreadable author"),
                )
            })?;
        let (ident, date) = author;
        let (name, email) = ident.rsplit_once(" <").unwrap_or((ident, ""));
        env.push(("GIT_AUTHOR_NAME".to_owned(), name.to_owned()));
        env.push(("GIT_AUTHOR_EMAIL".to_owned(), email.to_owned()));
        env.push(("GIT_AUTHOR_DATE".to_owned(), date.to_owned()));
    }
    if !GitVcs::has_identity(run_in)? {
        env.extend(
            super::records::FALLBACK_IDENTITY
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
        );
    }
    let setting = format!("i18n.commitEncoding={encoding}");
    let mut args: Vec<String> = vec!["-c".into(), setting, "commit-tree".into(), tree];
    for p in &commit.parents {
        args.extend(["-p".to_owned(), p.as_str().to_owned()]);
    }
    args.extend(["-F".to_owned(), "-".to_owned()]);
    if GitVcs::signs_commits(run_in)? {
        args.push("-S".to_owned());
    }
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let written = GitVcs::run_bytes_in(&argv, run_in, &message, &env)?;
    super::records::commit_id(&String::from_utf8_lossy(&written), &argv, run_in)
}

fn raw_commit(dir: &Path, c: &CommitId) -> Result<(String, Vec<u8>), VcsError> {
    let raw = GitVcs::run_bytes_in(&["cat-file", "commit", c.as_str()], dir, &[], &[])?;
    let (head, body) = raw
        .windows(2)
        .position(|pair| pair == b"\n\n")
        .map_or((raw.len(), raw.len()), |at| (at, at + 2));
    Ok((
        String::from_utf8_lossy(&raw[..head]).into_owned(),
        raw[body..].to_vec(),
    ))
}

pub(super) fn compose_rewrites(
    run_in: &Path,
    key: &RecordKey,
    rewrites: &[(CommitId, Option<CommitId>)],
    tip: &CommitId,
) -> Result<Effect, VcsError> {
    let Some(Outcome::Integrated {
        rewrites: mut held,
        derived_resolved,
        ..
    }) = super::bring::record(run_in, key)?.and_then(|r| r.done)
    else {
        return Err(refused(run_in, Why::Moved, None));
    };
    for (was, now) in rewrites {
        let named = held.written.contains(was)
            || held
                .map
                .iter()
                .any(|(_, image)| image.as_ref() == Some(was));
        if !named {
            return Err(refused(run_in, Why::Moved, None));
        }
        if held.written.contains(was) {
            held.superseded.push(was.clone());
        }
        match now {
            Some(now) => {
                for w in held.written.iter_mut().filter(|w| *w == was) {
                    *w = now.clone();
                }
            }
            None => held.written.retain(|w| w != was),
        }
        for (_, image) in held.map.iter_mut() {
            if image.as_ref() == Some(was) {
                *image = now.clone();
            }
        }
    }
    super::bring::write_record(
        run_in,
        key,
        &Outcome::Integrated {
            tip: tip.clone(),
            rewrites: held,
            derived_resolved,
        },
    )?;
    Ok(Effect::Record {
        key: key.clone(),
        kept: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vcs::{Checkout, CommitWhat, RecoverHow, RestorePointMark};

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = crate::test_env::command("git")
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

    fn id(dir: &Path, rev: &str) -> CommitId {
        CommitId::parse(&git(dir, &["rev-parse", rev])).unwrap()
    }

    fn commit_file(dir: &Path, path: &str, text: &str, message: &str) {
        std::fs::write(dir.join(path), text).unwrap();
        git(dir, &["add", path]);
        git(dir, &["commit", "-q", "-m", message]);
    }

    /// `main`: base then `m`; `topic` (checked out): base then `t1`, `t2`.
    /// With `clash`, `m` and `t1` both change `f`.
    fn fixture(clash: bool) -> (tempfile::TempDir, CommitId) {
        let t = crate::tempdir().unwrap();
        let d = t.path();
        git(d, &["init", "-q", "-b", "main"]);
        crate::git::LineEndings::Verbatim.pin(d);
        git(d, &["config", "user.name", "t"]);
        git(d, &["config", "user.email", "t@t"]);
        commit_file(d, "f", "base\n", "base");
        let base = id(d, "HEAD");
        commit_file(d, if clash { "f" } else { "m" }, "main\n", "m");
        git(d, &["switch", "-q", "-c", "topic", base.as_str()]);
        commit_file(d, if clash { "f" } else { "t1" }, "topic\n", "t1");
        commit_file(d, "t2", "two\n", "t2");
        (t, base)
    }

    fn key(n: u32) -> RecordKey {
        RecordKey::Op {
            op: crate::op_state::OpId::new_now(),
            n,
        }
    }

    fn open(d: &Path) -> Checkout {
        super::super::handle::open(d).unwrap()
    }

    fn integrated(c: &Checkout, k: &RecordKey) -> (CommitId, Rewrites) {
        match c.store().record(k).unwrap().and_then(|r| r.done) {
            Some(Outcome::Integrated { tip, rewrites, .. }) => (tip, rewrites),
            other => panic!("{other:?}"),
        }
    }

    /// The rebase of `topic` onto `main` in a fixture, its plan running
    /// `exec` after each pick, and how the process ended.
    fn rebase_ending(clash: bool, exec: &str) -> (tempfile::TempDir, std::process::Output) {
        let (t, base) = fixture(clash);
        let d = t.path();
        let out = crate::test_env::command("git")
            .args(["rebase", "--interactive", "--exec", exec])
            .args(["--onto", "main", base.as_str()])
            .env("GIT_SEQUENCE_EDITOR", "true")
            .current_dir(d)
            .output()
            .unwrap();
        (t, out)
    }

    fn cut_short(d: &Path, out: &std::process::Output) -> bool {
        let private = PathBuf::from(git(d, &["rev-parse", "--absolute-git-dir"]));
        let common = d.join(git(d, &["rev-parse", "--git-common-dir"]));
        let at = At {
            dir: d,
            private_dir: &private,
            common_dir: &common,
        };
        ended_cut_short(at, out).unwrap()
    }

    #[test]
    fn a_merge_whose_conflict_a_recorded_resolution_resolved_reads_as_a_stop() {
        for comment in ["#", ";", "auto"] {
            let (t, _) = fixture(true);
            let d = t.path();
            git(d, &["config", "rerere.enabled", "true"]);
            git(d, &["config", "rerere.autoupdate", "true"]);
            git(d, &["config", "core.commentChar", comment]);
            let merge = || {
                crate::test_env::command("git")
                    .args(["merge", "--no-ff", "--no-edit", "main"])
                    .current_dir(d)
                    .output()
                    .unwrap()
            };
            assert!(!merge().status.success(), "{comment}");
            git(d, &["checkout", "--ours", "f"]);
            git(d, &["add", "f"]);
            git(d, &["commit", "-q", "--no-edit"]);
            git(d, &["reset", "-q", "--hard", "HEAD~1"]);
            let out = merge();
            assert_eq!(out.status.code(), Some(1), "{comment}");
            assert!(
                git(d, &["ls-files", "-u"]).is_empty(),
                "rerere resolved it: {comment}"
            );
            assert!(!cut_short(d, &out), "core.commentChar={comment}");
        }
    }

    #[test]
    fn a_merge_that_ends_by_a_code_with_no_conflict_reads_cut_short() {
        for clash in [false, true] {
            let (t, _) = fixture(clash);
            let d = t.path();
            if !clash {
                let hooks = d.join(".git/hooks");
                std::fs::create_dir_all(&hooks).unwrap();
                std::fs::write(hooks.join("pre-merge-commit"), "#!/bin/sh\nexit 1\n").unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(
                        hooks.join("pre-merge-commit"),
                        std::fs::Permissions::from_mode(0o755),
                    )
                    .unwrap();
                }
            }
            let out = crate::test_env::command("git")
                .args(["merge", "--no-ff", "--no-edit", "main"])
                .current_dir(d)
                .output()
                .unwrap();
            assert!(!out.status.success(), "the hook refused the merge: {clash}");
            assert_eq!(out.status.code(), Some(1), "{clash}");
            assert!(d.join(".git/MERGE_HEAD").exists(), "{clash}");
            assert_eq!(cut_short(d, &out), !clash, "conflicted: {clash}");
        }
    }

    #[test]
    fn a_replay_that_ends_by_a_code_leaving_no_mark_of_a_stop_reads_cut_short() {
        let own = format!("{} exit 1", super::super::replay::OWN_EXEC);
        let (t, out) = rebase_ending(false, &own);
        assert_eq!(out.status.code(), Some(1));
        assert!(cut_short(t.path(), &out), "a kill that exits by a code");

        let (t, out) = rebase_ending(false, "exit 1");
        assert!(
            !cut_short(t.path(), &out),
            "the operator's exec failed: a stop"
        );

        let (t, out) = rebase_ending(true, ": rec");
        assert_eq!(out.status.code(), Some(1));
        assert!(!cut_short(t.path(), &out), "a conflict: a stop");
    }

    #[test]
    fn a_clean_replay_moves_the_branch_and_records_each_picks_image() {
        let (t, base) = fixture(false);
        let d = t.path();
        let c = open(d);
        let k = key(1);
        let seen = c.view().unwrap();
        let done = c
            .integrate(
                &seen,
                Integration::Replay {
                    onto: id(d, "main"),
                    from: base,
                    derived: DerivedContentPolicy::keep_target_side(),
                    key: k.clone(),
                },
            )
            .unwrap();
        assert!(matches!(done, Integrated::Done { .. }));
        let (tip, rewrites) = integrated(&c, &k);
        assert_eq!(tip, id(d, "topic"));
        assert!(rewrites.complete);
        assert_eq!(rewrites.map.len(), 2);
        assert_eq!(rewrites.written.len(), 2);
        assert!(read_state(&super::super::bring::private_dir_of(d).unwrap())
            .unwrap()
            .is_none());
    }

    #[test]
    fn a_replay_that_conflicts_stops_under_its_key_and_resume_finishes_it() {
        let (t, base) = fixture(true);
        let d = t.path();
        let c = open(d);
        let k = key(2);
        let seen = c.view().unwrap();
        let stopped = c
            .integrate(
                &seen,
                Integration::Replay {
                    onto: id(d, "main"),
                    from: base,
                    derived: DerivedContentPolicy::keep_target_side(),
                    key: k.clone(),
                },
            )
            .unwrap();
        let Integrated::Stopped {
            view, conflicts, ..
        } = stopped
        else {
            panic!("{stopped:?}")
        };
        assert_eq!(conflicts.len(), 1);
        let st = view.stopped.clone().unwrap();
        assert_eq!(st.record.as_ref(), Some(&k));
        assert!(!st.cut_short);
        let rec = c.store().record(&k).unwrap().unwrap();
        assert_eq!(
            rec.vcs_stop,
            Some(crate::vcs::VcsStop {
                kind: StoppedKind::Replay,
                cut_short: false
            })
        );
        let again = c.resume(&view).unwrap();
        assert!(matches!(
            again,
            Resumed::Integration(Integrated::Stopped { .. })
        ));
        std::fs::write(d.join("f"), "resolved\n").unwrap();
        git(d, &["add", "f"]);
        let view = c.view().unwrap();
        let done = c.resume(&view).unwrap();
        assert!(matches!(
            done,
            Resumed::Integration(Integrated::Done { .. })
        ));
        let (tip, rewrites) = integrated(&c, &k);
        assert_eq!(tip, id(d, "topic"));
        assert!(rewrites.complete, "{rewrites:?}");
    }

    #[test]
    fn a_replay_finished_with_git_directly_reads_as_finished_from_its_record() {
        let (t, base) = fixture(true);
        let d = t.path();
        let c = open(d);
        let k = key(3);
        let seen = c.view().unwrap();
        c.integrate(
            &seen,
            Integration::Replay {
                onto: id(d, "main"),
                from: base,
                derived: DerivedContentPolicy::keep_target_side(),
                key: k.clone(),
            },
        )
        .unwrap();
        std::fs::write(d.join("f"), "resolved\n").unwrap();
        git(d, &["add", "f"]);
        let out = crate::test_env::command("git")
            .args(["-c", "core.editor=true", "rebase", "--continue"])
            .current_dir(d)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rec = c.store().record(&k).unwrap().unwrap();
        assert_eq!(rec.vcs_stop, None);
        let (tip, rewrites) = integrated(&c, &k);
        assert_eq!(tip, id(d, "topic"));
        assert!(rewrites.complete, "{rewrites:?}");
    }

    fn merge(with: CommitId, order: MergeOrder, conclude: Conclude, k: &RecordKey) -> Integration {
        Integration::Merge {
            with,
            order,
            message: "merge".to_owned(),
            notes: Vec::new(),
            derived: DerivedContentPolicy::keep_target_side(),
            conclude,
            key: k.clone(),
        }
    }

    #[test]
    fn a_merge_puts_its_parents_in_the_order_it_names_and_never_fast_forwards() {
        for order in [MergeOrder::HeadFirst, MergeOrder::IncomingFirst] {
            let (t, _) = fixture(false);
            let d = t.path();
            let c = open(d);
            let k = key(4);
            let start = id(d, "topic");
            let with = id(d, "main");
            let seen = c.view().unwrap();
            let done = c
                .integrate(&seen, merge(with.clone(), order, Conclude::ByVcs, &k))
                .unwrap();
            assert!(matches!(done, Integrated::Done { .. }), "{order:?}");
            let parents = parents_of(d, &id(d, "topic")).unwrap();
            let expected = match order {
                MergeOrder::HeadFirst => vec![start, with],
                MergeOrder::IncomingFirst => vec![with, start],
            };
            assert_eq!(parents, expected, "{order:?}");
            assert!(integrated(&c, &k).1.complete);
        }
    }

    #[test]
    fn an_incoming_first_merge_of_a_commit_the_branch_holds_is_still_a_merge_incoming_first() {
        let (t, base) = fixture(false);
        let d = t.path();
        let c = open(d);
        let k = key(4);
        let start = id(d, "topic");
        let done = c
            .integrate(
                &c.view().unwrap(),
                merge(base.clone(), MergeOrder::IncomingFirst, Conclude::ByVcs, &k),
            )
            .unwrap();
        assert!(matches!(done, Integrated::Done { .. }), "{done:?}");
        assert_eq!(parents_of(d, &id(d, "topic")).unwrap(), vec![base, start]);
    }

    #[test]
    fn a_head_first_merge_of_a_commit_the_branch_holds_is_done_with_no_commit() {
        let (t, base) = fixture(false);
        let d = t.path();
        let c = open(d);
        let k = key(4);
        let start = id(d, "topic");
        let done = c
            .integrate(
                &c.view().unwrap(),
                merge(base, MergeOrder::HeadFirst, Conclude::ByVcs, &k),
            )
            .unwrap();
        assert!(matches!(done, Integrated::Done { .. }), "{done:?}");
        assert_eq!(id(d, "topic"), start);
        let (tip, rewrites) = integrated(&c, &k);
        assert_eq!(tip, start);
        assert!(rewrites.written.is_empty(), "{rewrites:?}");
        assert!(rewrites.complete, "{rewrites:?}");
    }

    #[test]
    fn a_copy_of_commits_the_branch_already_holds_is_done_with_nothing_copied() {
        let (t, _) = fixture(false);
        let d = t.path();
        let t1 = id(d, "topic~1");
        git(d, &["switch", "-q", "main"]);
        commit_file(d, "t1", "topic\n", "t1 by hand");
        let start = id(d, "main");
        let c = open(d);
        let k = key(6);
        let how = Integration::Copy {
            commits: vec![t1.clone()],
            mainline: None,
            conclude: Conclude::ByVcs,
            key: k.clone(),
        };
        let done = c.integrate(&c.view().unwrap(), how).unwrap();
        assert!(matches!(done, Integrated::Done { .. }), "{done:?}");
        assert_eq!(id(d, "main"), start);
        let (_, rewrites) = integrated(&c, &k);
        assert_eq!(rewrites.map, vec![(t1, None)]);
    }

    #[test]
    fn a_replay_reports_no_derived_path_only_its_target_changed() {
        let t = crate::tempdir().unwrap();
        let d = t.path();
        git(d, &["init", "-q", "-b", "main"]);
        git(d, &["config", "user.name", "t"]);
        git(d, &["config", "user.email", "t@t"]);
        commit_file(d, ".gitattributes", "d merge=rwv-ours\n", "declare");
        commit_file(d, "d", "base\n", "base d");
        let base = id(d, "HEAD");
        commit_file(d, "d", "main\n", "main regenerates d");
        git(d, &["switch", "-q", "-c", "topic", base.as_str()]);
        commit_file(d, "t", "topic\n", "t");
        let c = open(d);
        let k = key(12);
        let done = c
            .integrate(
                &c.view().unwrap(),
                Integration::Replay {
                    onto: id(d, "main"),
                    from: id(d, "main"),
                    derived: DerivedContentPolicy::keep_target_side(),
                    key: k.clone(),
                },
            )
            .unwrap();
        assert!(matches!(done, Integrated::Done { .. }), "{done:?}");
        match c.store().record(&k).unwrap().and_then(|r| r.done) {
            Some(Outcome::Integrated {
                derived_resolved, ..
            }) => assert!(derived_resolved.is_empty(), "{derived_resolved:?}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_merge_concluded_by_core_refuses_any_commit_but_its_own_conclusion() {
        let (t, _) = fixture(false);
        let d = t.path();
        let c = open(d);
        let k = key(5);
        let start = id(d, "topic");
        let with = id(d, "main");
        let seen = c.view().unwrap();
        let composed = c
            .integrate(
                &seen,
                merge(with.clone(), MergeOrder::HeadFirst, Conclude::ByCore, &k),
            )
            .unwrap();
        let Integrated::Composed { view, .. } = composed else {
            panic!("{composed:?}")
        };
        assert_eq!(id(d, "topic"), start);
        std::fs::write(d.join("lock"), "relocked\n").unwrap();
        git(d, &["add", "lock"]);
        let view = c.view().unwrap_or(view);
        let plain = c.commit(&view, CommitWhat::AllEdits, "x", &[], Some(&k));
        assert!(
            matches!(&plain, Err(VcsError::Refused { refusal, .. }) if refusal.why == Why::Stopped),
            "{plain:?}"
        );
        let other = c.commit(&view, CommitWhat::Composed, "x", &[], Some(&key(6)));
        assert!(
            matches!(&other, Err(VcsError::Refused { refusal, .. }) if refusal.why == Why::Stopped),
            "{other:?}"
        );
        let made = c
            .commit(&view, CommitWhat::Composed, "merged", &[], Some(&k))
            .unwrap();
        let made_id = made.id.clone().unwrap();
        assert_eq!(parents_of(d, &made_id).unwrap(), vec![start, with]);
        assert_eq!(id(d, "topic"), made_id);
        assert!(made.view.stopped.is_none(), "{:?}", made.view.stopped);
        assert_eq!(git(d, &["show", "topic:lock"]), "relocked");
        assert!(integrated(&c, &k).1.complete);
    }

    #[test]
    fn a_conclusion_killed_after_its_commit_recovers_as_finished_not_as_its_stop() {
        let (t, _) = fixture(false);
        let d = t.path();
        let c = open(d);
        let k = key(5);
        let start = id(d, "topic");
        let with = id(d, "main");
        let seen = c.view().unwrap();
        c.integrate(
            &seen,
            merge(with.clone(), MergeOrder::HeadFirst, Conclude::ByCore, &k),
        )
        .unwrap();
        let state = read_state(&super::super::bring::private_dir_of(d).unwrap())
            .unwrap()
            .unwrap();
        let marker = Marker::new(
            Operation::Resume,
            Some(k.clone()),
            Standpoint::of(&c.view().unwrap()),
            Intent::Resume {
                branch: state.branch.clone(),
                start: state.start.clone(),
                kind: state.operation,
            },
        );
        let private = super::super::bring::private_dir_of(d).unwrap();
        std::fs::write(
            private.join("rwv-marker"),
            serde_json::to_vec(&marker).unwrap(),
        )
        .unwrap();
        let tree = git(d, &["write-tree"]);
        let made = git(
            d,
            &[
                "commit-tree",
                &tree,
                "-p",
                start.as_str(),
                "-p",
                with.as_str(),
                "-m",
                "merged",
            ],
        );
        git(
            d,
            &["update-ref", "refs/heads/topic", &made, start.as_str()],
        );
        let view = c.view().unwrap();
        assert!(view.interrupted.is_some() && view.stopped.is_some());
        let r = c.recover(&view, RecoverHow::Resolve).unwrap();
        assert!(matches!(r, Recovered::Finished { .. }), "{r:?}");
        let after = c.view().unwrap();
        assert!(after.stopped.is_none(), "{:?}", after.stopped);
        assert_eq!(integrated(&c, &k).0.as_str(), made);
    }

    #[test]
    fn a_copy_maps_each_commit_to_its_copy_and_reads_an_empty_one_as_dropped() {
        let (t, base) = fixture(false);
        let d = t.path();
        git(d, &["switch", "-q", "-c", "other", base.as_str()]);
        commit_file(d, "t2", "two\n", "same as t2");
        let same = id(d, "HEAD");
        commit_file(d, "o", "o\n", "o");
        let o = id(d, "HEAD");
        git(d, &["switch", "-q", "topic"]);
        let c = open(d);
        let k = key(7);
        let seen = c.view().unwrap();
        let done = c
            .integrate(
                &seen,
                Integration::Copy {
                    commits: vec![same.clone(), o.clone()],
                    mainline: None,
                    conclude: Conclude::ByVcs,
                    key: k.clone(),
                },
            )
            .unwrap();
        assert!(matches!(done, Integrated::Done { .. }), "{done:?}");
        let (tip, rewrites) = integrated(&c, &k);
        assert_eq!(tip, id(d, "topic"));
        assert_eq!(rewrites.map, vec![(same, None), (o, Some(tip))]);
        assert!(rewrites.complete);
    }

    #[test]
    fn recover_records_a_replay_git_left_mid_way_as_cut_short_and_never_continues_it() {
        let (t, base) = fixture(false);
        let d = t.path();
        let c = open(d);
        let k = key(8);
        let start = id(d, "topic");
        let seen = c.view().unwrap();
        let private = super::super::bring::private_dir_of(d).unwrap();
        let marker = Marker::new(
            Operation::Replay,
            Some(k.clone()),
            Standpoint::of(&seen),
            Intent::Replay {
                branch: Some(crate::vcs::RawRefName::new("topic")),
                start: start.clone(),
                onto: id(d, "main"),
                from: base.clone(),
            },
        );
        git(
            d,
            &[
                "-c",
                "sequence.editor=perl -i -pe '$_ .= \"break\\n\" if $. == 1'",
                "rebase",
                "-i",
                "--onto",
                "main",
                base.as_str(),
            ],
        );
        std::fs::write(
            private.join("rwv-marker"),
            serde_json::to_vec(&marker).unwrap(),
        )
        .unwrap();
        let view = c.view().unwrap();
        assert!(view.interrupted.is_some(), "{view:?}");
        let recovered = c.recover(&view, RecoverHow::Resolve).unwrap();
        assert!(matches!(recovered, Recovered::LeftStopped { .. }));
        let view = c.view().unwrap();
        let st = view.stopped.clone().unwrap();
        assert!(st.cut_short);
        assert_eq!(st.record, Some(k.clone()));
        assert_eq!(id(d, "topic"), start, "recover continued the replay");
        assert_eq!(
            c.store().record(&k).unwrap().unwrap().vcs_stop,
            Some(crate::vcs::VcsStop {
                kind: StoppedKind::Replay,
                cut_short: true
            })
        );
    }

    fn replayed(d: &Path, base: &CommitId, k: &RecordKey) -> Checkout {
        let c = open(d);
        let seen = c.view().unwrap();
        c.integrate(
            &seen,
            Integration::Replay {
                onto: id(d, "main"),
                from: base.clone(),
                derived: DerivedContentPolicy::keep_target_side(),
                key: k.clone(),
            },
        )
        .unwrap();
        c
    }

    #[test]
    fn a_rewrite_core_drops_leaves_the_records_images_and_written_commits() {
        let (t, base) = fixture(false);
        let d = t.path();
        let k = key(9);
        let c = replayed(d, &base, &k);
        let (tip, before) = integrated(&c, &k);
        let first = before.written[0].clone();
        c.store()
            .compose_rewrites(&k, &[(tip.clone(), None)], &first)
            .unwrap();
        let (now_tip, after) = integrated(&c, &k);
        assert_eq!(now_tip, first);
        assert_eq!(after.written, vec![first.clone()]);
        assert_eq!(after.map[1].1, None, "{after:?}");
        assert_eq!(after.map[0].1, Some(first));
        let stranger = id(d, "main");
        let refused = c
            .store()
            .compose_rewrites(&k, &[(stranger.clone(), Some(stranger))], &tip);
        assert!(
            matches!(refused, Err(VcsError::Refused { .. })),
            "{refused:?}"
        );
    }

    #[test]
    fn a_written_commit_takes_a_changed_tree_and_anothers_message_and_author() {
        let (t, _) = fixture(false);
        let d = t.path();
        let of = id(d, "topic");
        let c = open(d);
        let changes = [crate::vcs::FileChange {
            path: "t2".to_owned(),
            content: Some(b"changed\n".to_vec()),
        }];
        let notes = [Annotation {
            key: "Rwv-Pin".into(),
            value: "x".into(),
        }];
        let made = c
            .store()
            .write_commit(crate::vcs::NewCommit {
                tree: crate::vcs::TreeFrom::Changed {
                    of: of.clone(),
                    changes: &changes,
                },
                parents: vec![id(d, "topic~1")],
                message: crate::vcs::MessageFrom::Like {
                    of: of.clone(),
                    key: "Rwv-Pin",
                    notes: &notes,
                },
                authorship: crate::vcs::Authorship::Of(of.clone()),
            })
            .unwrap();
        assert_eq!(
            git(d, &["show", &format!("{}:t2", made.as_str())]),
            "changed"
        );
        assert_eq!(git(d, &["log", "-1", "--format=%s", made.as_str()]), "t2");
        assert!(git(d, &["log", "-1", "--format=%B", made.as_str()]).contains("Rwv-Pin: x"));
        assert_eq!(
            git(d, &["log", "-1", "--format=%an %ad", made.as_str()]),
            git(d, &["log", "-1", "--format=%an %ad", of.as_str()])
        );
        assert_eq!(id(d, "topic"), of, "write_commit moves no ref");
    }

    #[test]
    fn abort_canceling_a_cut_short_replay_keeps_the_resolution_it_had_committed() {
        let t = crate::tempdir().unwrap();
        let d = t.path();
        git(d, &["init", "-q", "-b", "main"]);
        git(d, &["config", "user.name", "t"]);
        git(d, &["config", "user.email", "t@t"]);
        commit_file(d, "f", "base\n", "base");
        commit_file(d, "g", "base\n", "base g");
        let base = id(d, "HEAD");
        commit_file(d, "f", "main\n", "m");
        commit_file(d, "g", "main\n", "mg");
        git(d, &["switch", "-q", "-c", "topic", base.as_str()]);
        commit_file(d, "f", "topic\n", "t1");
        commit_file(d, "g", "topic\n", "t2");
        let start = id(d, "topic");
        let c = open(d);
        let op = crate::op_state::OpId::new_now();
        let sp = crate::op_state::SavepointKey::Op(op.clone());
        let k = RecordKey::Op { op, n: 1 };
        c.store()
            .file_savepoints(
                &sp,
                &[crate::vcs::SavepointFiling::checkout(
                    d,
                    &crate::git::handle::open(d).and_then(|c| c.view()).unwrap(),
                )],
            )
            .unwrap();
        let seen = c.view().unwrap();
        c.integrate(
            &seen,
            Integration::Replay {
                onto: id(d, "main"),
                from: base,
                derived: DerivedContentPolicy::keep_target_side(),
                key: k.clone(),
            },
        )
        .unwrap();
        std::fs::write(d.join("f"), "TYPED\n").unwrap();
        git(d, &["add", "f"]);
        let stopped = c.resume(&c.view().unwrap()).unwrap();
        assert!(matches!(
            stopped,
            Resumed::Integration(Integrated::Stopped { .. })
        ));
        let typed = id(d, "HEAD");
        git(d, &["reset", "-q", "--hard", "HEAD"]);
        let seen = c.view().unwrap();
        assert!(seen.edits.is_empty(), "{:?}", seen.edits);
        let plan = c
            .store()
            .plan_restore(vec![crate::vcs::RestoreTarget {
                key: sp.clone(),
                what: crate::vcs::RestoreWhat::Checkout {
                    checkout: c.clone(),
                    seen: Box::new(seen),
                    left: None,
                },
                wrote: Vec::new(),
                own_stop: Some(k.clone()),
            }])
            .unwrap();
        assert!(
            matches!(plan.lines[0].1, crate::vcs::RestoreLine::Cancel { .. }),
            "{:?}",
            plan.lines
        );
        let restored = c
            .store()
            .restore(plan, &crate::vcs::RestoreConsent::default())
            .unwrap();
        assert_eq!(id(d, "topic"), start);
        assert!(c.view().unwrap().stopped.is_none());
        let kept = git(
            d,
            &["for-each-ref", "--format=%(objectname)", "refs/rwv/backup/"],
        );
        let holds_typed = kept.lines().any(|b| {
            crate::test_env::command("git")
                .args(["merge-base", "--is-ancestor", typed.as_str(), b])
                .current_dir(d)
                .status()
                .unwrap()
                .success()
        });
        assert!(holds_typed, "kept {kept:?}; restored {:?}", restored.lines);
    }

    /// `how` stopped under an op's starting state, then `by_hand`, then that op's
    /// abort: the plan's one line, the branch's start, and, once restored,
    /// whether a restore point holds `f` as typed.
    fn abort_at_an_own_stop(
        d: &Path,
        branch: &str,
        how: impl FnOnce(&Path, RecordKey) -> Integration,
        by_hand: impl FnOnce(&Path),
    ) -> (crate::vcs::RestoreLine, CommitId, bool) {
        let c = open(d);
        let op = crate::op_state::OpId::new_now();
        let sp = crate::op_state::SavepointKey::Op(op.clone());
        let k = RecordKey::Op { op, n: 1 };
        c.store()
            .file_savepoints(
                &sp,
                &[crate::vcs::SavepointFiling::checkout(
                    d,
                    &crate::git::handle::open(d).and_then(|c| c.view()).unwrap(),
                )],
            )
            .unwrap();
        let start = id(d, branch);
        let seen = c.view().unwrap();
        c.integrate(&seen, how(d, k.clone())).unwrap();
        by_hand(d);
        let seen = c.view().unwrap();
        let plan = c
            .store()
            .plan_restore(vec![crate::vcs::RestoreTarget {
                key: sp.clone(),
                what: crate::vcs::RestoreWhat::Checkout {
                    checkout: c.clone(),
                    seen: Box::new(seen),
                    left: None,
                },
                wrote: Vec::new(),
                own_stop: Some(k),
            }])
            .unwrap();
        let line = plan.lines[0].1.clone();
        c.store()
            .restore(plan, &crate::vcs::RestoreConsent::default())
            .unwrap();
        let kept = git(
            d,
            &["for-each-ref", "--format=%(objectname)", "refs/rwv/backup/"],
        );
        let typed = kept.lines().any(|b| {
            crate::test_env::command("git")
                .args(["log", "--format=%H", b])
                .current_dir(d)
                .output()
                .unwrap()
                .stdout
                .split(|c| *c == b'\n')
                .filter(|l| !l.is_empty())
                .any(|commit| {
                    crate::test_env::command("git")
                        .args(["show", &format!("{}:f", String::from_utf8_lossy(commit))])
                        .current_dir(d)
                        .output()
                        .is_ok_and(|o| o.stdout == b"typed\n")
                })
        });
        (line, start, typed)
    }

    fn replay(d: &Path, key: RecordKey) -> Integration {
        Integration::Replay {
            onto: id(d, "main"),
            from: id(d, "main~1"),
            derived: DerivedContentPolicy::keep_target_side(),
            key,
        }
    }

    fn type_f(d: &Path, commit: &[&str]) {
        std::fs::write(d.join("f"), "typed\n").unwrap();
        git(d, &["add", "f"]);
        git(d, commit);
    }

    #[test]
    fn abort_at_an_own_stop_keeps_and_resets_a_commit_typed_there() {
        let (t, _) = fixture(true);
        let d = t.path();
        let (line, start, typed) = abort_at_an_own_stop(d, "topic", replay, |d| {
            type_f(d, &["commit", "-q", "-m", "typed at the stop"])
        });
        assert!(
            matches!(line, crate::vcs::RestoreLine::Cancel { .. }),
            "{line:?}"
        );
        assert_eq!(id(d, "HEAD"), start);
        assert_eq!(id(d, "topic"), start);
        assert!(typed, "the commit typed at the stop is kept");
    }

    #[test]
    fn a_restores_marker_names_the_operation_it_restores_for() {
        let (t, _) = fixture(true);
        let d = t.path();
        let seen_at = d.join(".git").join("marker-seen");
        let (line, _, _) = abort_at_an_own_stop(d, "topic", replay, |d| {
            let hook = d.join(".git").join("hooks").join("reference-transaction");
            std::fs::write(
                &hook,
                "#!/bin/sh\n[ -f .git/rwv-marker ] && cp .git/rwv-marker .git/marker-seen\nexit 0\n",
            )
            .unwrap();
            #[cfg(unix)]
            std::fs::set_permissions(
                &hook,
                <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
            )
            .unwrap();
        });
        assert!(
            matches!(line, crate::vcs::RestoreLine::Cancel { .. }),
            "{line:?}"
        );
        let marker: super::super::bracket::Marker =
            serde_json::from_slice(&std::fs::read(seen_at).unwrap()).unwrap();
        assert_eq!(marker.operation, Operation::Restore);
        assert!(
            matches!(&marker.key, Some(RecordKey::Op { .. })),
            "{:?}",
            marker.key
        );
    }

    /// A clean replay under a starting state, `edit`, then abort with the
    /// replay's tip as the one it wrote: the line, and the marks of the
    /// restore points abort left.
    fn abort_a_clean_replay(
        edit: impl FnOnce(&Path),
    ) -> (crate::vcs::RestoreLine, Vec<Option<RestorePointMark>>) {
        abort_a_clean_replay_of(
            |_| {},
            |d| {
                edit(d);
                Vec::new()
            },
        )
        .0
    }

    /// [`abort_a_clean_replay`] after `setup` shapes the fixture, keeping the
    /// tempdir and every restore point's tip as `inspect` asks.
    #[allow(clippy::type_complexity)]
    fn abort_a_clean_replay_of(
        setup: impl FnOnce(&Path),
        edit: impl FnOnce(&Path) -> Vec<String>,
    ) -> (
        (crate::vcs::RestoreLine, Vec<Option<RestorePointMark>>),
        tempfile::TempDir,
        Vec<String>,
    ) {
        let (t, base) = fixture(false);
        let d = t.path();
        setup(d);
        let c = open(d);
        let op = crate::op_state::OpId::new_now();
        let sp = crate::op_state::SavepointKey::Op(op.clone());
        c.store()
            .file_savepoints(
                &sp,
                &[crate::vcs::SavepointFiling::checkout(
                    d,
                    &crate::git::handle::open(d).and_then(|c| c.view()).unwrap(),
                )],
            )
            .unwrap();
        let k = RecordKey::Op { op, n: 1 };
        let c = replayed(d, &base, &k);
        let wrote = id(d, "topic");
        let asked: Vec<(String, Vec<u8>)> = edit(d)
            .into_iter()
            .map(|path| {
                let bytes = std::fs::read(d.join(&path)).unwrap();
                (path, bytes)
            })
            .collect();
        let plan = c
            .store()
            .plan_restore(vec![crate::vcs::RestoreTarget {
                key: sp.clone(),
                what: crate::vcs::RestoreWhat::Checkout {
                    checkout: c.clone(),
                    seen: Box::new(c.view().unwrap()),
                    left: None,
                },
                wrote: vec![wrote],
                own_stop: None,
            }])
            .unwrap();
        let line = plan.lines[0].1.clone();
        c.store()
            .restore(plan, &crate::vcs::RestoreConsent::default())
            .unwrap();
        let backups = GitVcs::store_view(d).unwrap().kept.backups;
        let marks = backups.iter().map(|b| b.mark).collect();
        let held = asked
            .iter()
            .filter(|(path, bytes)| {
                backups.iter().any(|b| {
                    crate::test_env::command("git")
                        .args(["show", &format!("{}:{path}", b.tip.id().as_str())])
                        .current_dir(d)
                        .output()
                        .unwrap()
                        .stdout
                        == *bytes
                })
            })
            .map(|(path, _)| path.clone())
            .collect();
        ((line, marks), t, held)
    }

    #[test]
    fn abort_moving_back_keeps_then_clears_an_ignored_file_in_its_way() {
        let ((line, _), t, held) = abort_a_clean_replay_of(
            |d| {
                git(d, &["switch", "-q", "main"]);
                git(d, &["rm", "-q", "f"]);
                git(d, &["commit", "-q", "-m", "no f"]);
                git(d, &["switch", "-q", "topic"]);
            },
            |d| {
                let exclude = git(d, &["rev-parse", "--git-path", "info/exclude"]);
                std::fs::write(d.join(exclude), "f\n").unwrap();
                std::fs::write(d.join("f"), "only copy\n").unwrap();
                vec!["f".to_owned()]
            },
        );
        assert!(
            matches!(line, crate::vcs::RestoreLine::MoveBack { .. }),
            "{line:?}"
        );
        assert_eq!(
            std::fs::read_to_string(t.path().join("f")).unwrap(),
            "base\n"
        );
        assert_eq!(held, ["f"], "the ignored file is kept before it is cleared");
    }

    #[test]
    fn a_foreign_stop_on_a_tip_the_operation_wrote_stands_in_aborts_way() {
        let (t, base) = fixture(false);
        let d = t.path();
        let c = open(d);
        let op = crate::op_state::OpId::new_now();
        let sp = crate::op_state::SavepointKey::Op(op.clone());
        c.store()
            .file_savepoints(
                &sp,
                &[crate::vcs::SavepointFiling::checkout(
                    d,
                    &crate::git::handle::open(d).and_then(|c| c.view()).unwrap(),
                )],
            )
            .unwrap();
        let k = RecordKey::Op { op, n: 1 };
        let c = replayed(d, &base, &k);
        let wrote = id(d, "topic");
        git(d, &["branch", "other", base.as_str()]);
        git(d, &["switch", "-q", "other"]);
        commit_file(d, "t2", "other\n", "other t2");
        git(d, &["switch", "-q", "topic"]);
        let merge = crate::test_env::command("git")
            .args(["merge", "-q", "other"])
            .current_dir(d)
            .output()
            .unwrap();
        assert!(
            !merge.status.success(),
            "the foreign merge was meant to stop"
        );
        let plan_for = |wrote: Vec<CommitId>| {
            c.store()
                .plan_restore(vec![crate::vcs::RestoreTarget {
                    key: sp.clone(),
                    what: crate::vcs::RestoreWhat::Checkout {
                        checkout: c.clone(),
                        seen: Box::new(c.view().unwrap()),
                        left: None,
                    },
                    wrote,
                    own_stop: None,
                }])
                .unwrap()
                .lines
                .remove(0)
                .1
        };
        let line = plan_for(vec![wrote]);
        assert!(
            matches!(line, crate::vcs::RestoreLine::StoppedInTheWay { .. }),
            "{line:?}"
        );
        let line = plan_for(Vec::new());
        assert!(
            matches!(line, crate::vcs::RestoreLine::LeaveStopped { .. }),
            "{line:?}"
        );
    }

    #[test]
    fn abort_switching_back_off_a_branch_with_nothing_edited_keeps_no_working_copy() {
        let (t, _) = fixture(false);
        let d = t.path();
        git(d, &["switch", "-q", "main"]);
        let c = open(d);
        let sp = crate::op_state::SavepointKey::Op(crate::op_state::OpId::new_now());
        c.store()
            .file_savepoints(
                &sp,
                &[crate::vcs::SavepointFiling::checkout(
                    d,
                    &crate::git::handle::open(d).and_then(|c| c.view()).unwrap(),
                )],
            )
            .unwrap();
        git(d, &["switch", "-q", "topic"]);
        let plan = c
            .store()
            .plan_restore(vec![crate::vcs::RestoreTarget {
                key: sp.clone(),
                what: crate::vcs::RestoreWhat::Checkout {
                    checkout: c.clone(),
                    seen: Box::new(c.view().unwrap()),
                    left: Some(crate::vcs::Attached::Branch(RawRefName::new("topic"))),
                },
                wrote: Vec::new(),
                own_stop: None,
            }])
            .unwrap();
        assert!(
            matches!(plan.lines[0].1, crate::vcs::RestoreLine::SwitchBack { .. }),
            "{:?}",
            plan.lines
        );
        c.store()
            .restore(plan, &crate::vcs::RestoreConsent::default())
            .unwrap();
        assert_eq!(git(d, &["branch", "--show-current"]), "main");
        let marks: Vec<_> = GitVcs::store_view(d)
            .unwrap()
            .kept
            .backups
            .iter()
            .map(|b| b.mark)
            .collect();
        assert!(
            !marks.contains(&Some(RestorePointMark::AbortedWorkingCopy)),
            "{marks:?}"
        );
    }

    #[test]
    fn a_restore_cut_short_after_its_files_moved_finishes_without_keeping_its_own_writes() {
        let (t, base) = fixture(false);
        let d = t.path();
        let c = open(d);
        let op = crate::op_state::OpId::new_now();
        let sp = crate::op_state::SavepointKey::Op(op.clone());
        c.store()
            .file_savepoints(
                &sp,
                &[crate::vcs::SavepointFiling::checkout(
                    d,
                    &crate::git::handle::open(d).and_then(|c| c.view()).unwrap(),
                )],
            )
            .unwrap();
        let start = id(d, "topic");
        let k = RecordKey::Op { op, n: 1 };
        let c = replayed(d, &base, &k);
        let wrote = id(d, "topic");
        let hook = d.join(".git").join("hooks").join("reference-transaction");
        std::fs::write(
            &hook,
            "#!/bin/sh\n[ \"$1\" = prepared ] || exit 0\ngrep -q ' refs/heads/topic$' && exit 1\nexit 0\n",
        )
        .unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(
            &hook,
            <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
        )
        .unwrap();
        let plan = c
            .store()
            .plan_restore(vec![crate::vcs::RestoreTarget {
                key: sp.clone(),
                what: crate::vcs::RestoreWhat::Checkout {
                    checkout: c.clone(),
                    seen: Box::new(c.view().unwrap()),
                    left: None,
                },
                wrote: vec![wrote.clone()],
                own_stop: None,
            }])
            .unwrap();
        c.store()
            .restore(plan, &crate::vcs::RestoreConsent::default())
            .expect_err("the hook refuses the branch's move back");
        std::fs::remove_file(&hook).unwrap();
        let view = c.view().unwrap();
        assert!(view.interrupted.is_some(), "{view:?}");
        assert_eq!(id(d, "topic"), wrote);
        c.recover(&view, RecoverHow::Resolve).unwrap();
        assert_eq!(id(d, "topic"), start);
        let marks: Vec<_> = GitVcs::store_view(d)
            .unwrap()
            .kept
            .backups
            .iter()
            .map(|b| b.mark)
            .collect();
        assert!(
            !marks.contains(&Some(RestorePointMark::AbortedWorkingCopy)),
            "{marks:?}"
        );
    }

    #[test]
    fn a_checkout_someone_else_attached_to_a_branch_the_op_moved_is_left_and_the_branch_blocks() {
        let (t, _) = fixture(false);
        let d = t.path();
        git(d, &["switch", "-q", "--detach", "main"]);
        let main = id(d, "main");
        let c = open(d);
        let op = crate::op_state::OpId::new_now();
        let sp = crate::op_state::SavepointKey::Op(op.clone());
        let target = crate::op_state::SavepointKey::LandInPlace(op);
        c.store()
            .file_savepoints(
                &sp,
                &[crate::vcs::SavepointFiling::checkout(
                    d,
                    &crate::git::handle::open(d).and_then(|c| c.view()).unwrap(),
                )],
            )
            .unwrap();
        c.store()
            .file_savepoints(
                &target,
                &[crate::vcs::SavepointFiling::Branch {
                    name: RawRefName::new("main"),
                    tip: main.clone(),
                }],
            )
            .unwrap();
        git(d, &["branch", "-f", "main", "topic"]);
        let moved = id(d, "main");
        git(d, &["switch", "-q", "main"]);
        let plan = c
            .store()
            .plan_restore(vec![
                crate::vcs::RestoreTarget {
                    key: sp.clone(),
                    what: crate::vcs::RestoreWhat::Checkout {
                        checkout: c.clone(),
                        seen: Box::new(c.view().unwrap()),
                        left: None,
                    },
                    wrote: vec![moved.clone()],
                    own_stop: None,
                },
                crate::vcs::RestoreTarget {
                    key: target.clone(),
                    what: crate::vcs::RestoreWhat::Branch(RawRefName::new("main")),
                    wrote: vec![moved.clone()],
                    own_stop: None,
                },
            ])
            .unwrap();
        assert!(
            matches!(&plan.lines[0].1, crate::vcs::RestoreLine::Foreign { at } if *at == Some(moved.clone())),
            "{:?}",
            plan.lines
        );
        assert!(
            matches!(&plan.lines[1].1, crate::vcs::RestoreLine::CannotSwitchBack { held_at, .. } if held_at.len() == 1),
            "{:?}",
            plan.lines
        );
    }

    #[test]
    fn abort_moving_back_only_its_own_tip_keeps_no_working_copy() {
        let (line, marks) = abort_a_clean_replay(|_| {});
        assert!(
            matches!(line, crate::vcs::RestoreLine::MoveBack { .. }),
            "{line:?}"
        );
        assert!(
            !marks.contains(&Some(RestorePointMark::AbortedWorkingCopy)),
            "{marks:?}"
        );
    }

    #[test]
    fn abort_moving_back_over_an_edit_keeps_the_working_copy() {
        let (line, marks) = abort_a_clean_replay(|d| {
            std::fs::write(d.join("t2"), "edited\n").unwrap();
        });
        assert!(
            matches!(line, crate::vcs::RestoreLine::MoveBack { .. }),
            "{line:?}"
        );
        assert!(
            marks.contains(&Some(RestorePointMark::AbortedWorkingCopy)),
            "{marks:?}"
        );
    }

    #[test]
    fn abort_at_an_own_stop_keeps_and_resets_an_amend_made_there() {
        let (t, _) = fixture(true);
        let d = t.path();
        let (line, start, typed) = abort_at_an_own_stop(d, "topic", replay, |d| {
            type_f(d, &["commit", "-q", "--amend", "--no-edit"])
        });
        assert!(
            matches!(line, crate::vcs::RestoreLine::Cancel { .. }),
            "{line:?}"
        );
        assert_eq!(id(d, "topic"), start);
        assert!(typed, "the amend made at the stop is kept");
    }

    #[test]
    fn abort_at_an_own_stop_keeps_and_resets_a_copy_typed_there() {
        let (t, _) = fixture(true);
        let d = t.path();
        let (t1, t2) = (id(d, "topic~1"), id(d, "topic"));
        git(d, &["switch", "-q", "main"]);
        let copy = |_: &Path, key| Integration::Copy {
            commits: vec![t1, t2],
            mainline: None,
            conclude: Conclude::ByVcs,
            key,
        };
        let (line, start, typed) = abort_at_an_own_stop(d, "main", copy, |d| {
            type_f(d, &["commit", "-q", "-m", "typed at the stop"])
        });
        assert!(
            matches!(line, crate::vcs::RestoreLine::Cancel { .. }),
            "{line:?}"
        );
        assert_eq!(id(d, "main"), start);
        assert!(typed, "the commit typed at the stop is kept");
    }

    #[test]
    fn abort_leaves_a_commit_made_after_the_integration_ended_as_foreign() {
        let (t, _) = fixture(false);
        let d = t.path();
        let (line, _, _) = abort_at_an_own_stop(d, "topic", replay, |d| {
            type_f(d, &["commit", "-q", "-m", "typed after"])
        });
        assert!(
            matches!(line, crate::vcs::RestoreLine::Foreign { .. }),
            "{line:?}"
        );
        assert_eq!(git(d, &["show", "topic:f"]), "typed");
    }

    #[test]
    fn resume_takes_a_commit_the_operator_made_at_the_replays_stop() {
        let (t, _) = fixture(true);
        let d = t.path();
        let c = open(d);
        let k = key(1);
        let stopped = c
            .integrate(&c.view().unwrap(), replay(d, k.clone()))
            .unwrap();
        assert!(matches!(stopped, Integrated::Stopped { .. }), "{stopped:?}");
        type_f(d, &["commit", "-q", "-m", "typed at the stop"]);
        let hand = id(d, "HEAD");
        let resumed = c.resume(&c.view().unwrap()).unwrap();
        assert!(
            matches!(resumed, Resumed::Integration(Integrated::Done { .. })),
            "{resumed:?}"
        );
        assert!(git(d, &["log", "--format=%H", "topic"]).contains(hand.as_str()));
    }

    #[test]
    fn resume_takes_a_commit_the_operator_made_at_a_detached_replays_stop() {
        let (t, _) = fixture(true);
        let d = t.path();
        git(d, &["switch", "-q", "--detach", "topic"]);
        let c = open(d);
        let k = key(1);
        let stopped = c
            .integrate(&c.view().unwrap(), replay(d, k.clone()))
            .unwrap();
        assert!(matches!(stopped, Integrated::Stopped { .. }), "{stopped:?}");
        type_f(d, &["commit", "-q", "-m", "typed at the stop"]);
        let hand = id(d, "HEAD");
        let resumed = c.resume(&c.view().unwrap()).unwrap();
        assert!(
            matches!(resumed, Resumed::Integration(Integrated::Done { .. })),
            "{resumed:?}"
        );
        assert!(git(d, &["log", "--format=%H", "HEAD"]).contains(hand.as_str()));
    }

    #[test]
    fn resume_takes_a_commit_the_operator_made_at_the_copys_stop() {
        let (t, _) = fixture(true);
        let d = t.path();
        let (t1, t2) = (id(d, "topic~1"), id(d, "topic"));
        git(d, &["switch", "-q", "main"]);
        let c = open(d);
        let k = key(1);
        let how = Integration::Copy {
            commits: vec![t1, t2],
            mainline: None,
            conclude: Conclude::ByVcs,
            key: k.clone(),
        };
        let stopped = c.integrate(&c.view().unwrap(), how).unwrap();
        assert!(matches!(stopped, Integrated::Stopped { .. }), "{stopped:?}");
        type_f(d, &["commit", "-q", "-m", "typed at the stop"]);
        let hand = id(d, "HEAD");
        let resumed = c.resume(&c.view().unwrap()).unwrap();
        assert!(
            matches!(resumed, Resumed::Integration(Integrated::Done { .. })),
            "{resumed:?}"
        );
        assert_eq!(id(d, "main~1"), hand);
    }

    /// `resumed` stopped before `next`, which git refused to begin copying.
    fn assert_refused(resumed: Resumed, next: &CommitId) {
        let Resumed::Integration(Integrated::Stopped {
            view,
            conflicts,
            vcs_said,
            ..
        }) = resumed
        else {
            panic!("{resumed:?}");
        };
        assert!(conflicts.is_empty(), "{conflicts:?}");
        assert!(view.stopped.is_some_and(|s| s.at.is_none()));
        let named = format!("did not begin to copy {}", next.short());
        assert!(vcs_said.contains(&named), "{vcs_said}");
    }

    /// The JSON is a 0.28.2 record of a copy stopped at its first commit.
    #[test]
    fn a_copy_0_28_2_stopped_does_not_pass_over_a_commit_git_refuses_to_begin() {
        let (t, _) = fixture(true);
        let d = t.path();
        let (t1, t2) = (id(d, "topic~1"), id(d, "topic"));
        git(d, &["switch", "-q", "main"]);
        let start = id(d, "main");
        let out = crate::test_env::command("git")
            .args(["cherry-pick", "-x", t1.as_str(), t2.as_str()])
            .current_dir(d)
            .output()
            .unwrap();
        assert!(!out.status.success());
        let k = key(1);
        let recorded = format!(
            r#"{{"key":{},"operation":"copy","branch":"main","start":"{start}","onto":null,"from":null,"sources":["{t1}","{t2}"],"derived":null,"conclude":"by-vcs","order":null,"message":null,"cut-short":false,"stood":"{start}","vcs-said":"error: could not apply"}}"#,
            serde_json::to_string(&k).unwrap()
        );
        let private = super::super::bring::private_dir_of(d).unwrap();
        std::fs::write(private.join(INTEGRATION_FILE), recorded).unwrap();
        type_f(d, &["add", "f"]);
        std::fs::write(d.join("t2"), "mine\n").unwrap();
        let c = open(d);
        assert_refused(c.resume(&c.view().unwrap()).unwrap(), &t2);
        assert_eq!(id(d, "main~1"), start);
        std::fs::remove_file(d.join("t2")).unwrap();
        assert_refused(c.resume(&c.view().unwrap()).unwrap(), &t2);
        assert!(c.store().record(&k).unwrap().unwrap().done.is_none());
    }

    #[test]
    fn a_copy_killed_where_git_refused_to_begin_a_commit_does_not_pass_over_it() {
        let (t, _) = fixture(false);
        let d = t.path();
        let (t1, t2) = (id(d, "topic~1"), id(d, "topic"));
        git(d, &["switch", "-q", "main"]);
        let c = open(d);
        let marker = Marker::new(
            Operation::Copy,
            Some(key(1)),
            Standpoint::of(&c.view().unwrap()),
            Intent::Copy {
                branch: Some(crate::vcs::RawRefName::new("main")),
                start: id(d, "main"),
                commits: vec![t1.clone(), t2.clone()],
            },
        );
        std::fs::write(d.join("t2"), "mine\n").unwrap();
        let out = crate::test_env::command("git")
            .args(["cherry-pick", "-x", t1.as_str(), t2.as_str()])
            .current_dir(d)
            .output()
            .unwrap();
        assert!(!out.status.success());
        let private = super::super::bring::private_dir_of(d).unwrap();
        let marked = serde_json::to_vec(&marker).unwrap();
        std::fs::write(private.join("rwv-marker"), marked).unwrap();
        let recovered = c.recover(&c.view().unwrap(), RecoverHow::Resolve).unwrap();
        assert!(matches!(recovered, Recovered::LeftStopped { .. }));
        for _ in 0..2 {
            assert_refused(c.resume(&c.view().unwrap()).unwrap(), &t2);
        }
        assert_eq!(std::fs::read_to_string(d.join("t2")).unwrap(), "mine\n");
    }

    #[test]
    fn a_replay_git_refuses_to_start_withdraws_its_marker_and_leaves_the_branch() {
        let (t, _) = fixture(false);
        let d = t.path();
        let hooks = git(d, &["rev-parse", "--git-path", "hooks"]);
        let hook = d.join(hooks).join("pre-rebase");
        std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(
            &hook,
            <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
        )
        .unwrap();
        let start = id(d, "topic");
        let c = open(d);
        let refused = c
            .integrate(&c.view().unwrap(), replay(d, key(1)))
            .expect_err("the pre-rebase hook refuses the replay");
        assert!(
            matches!(refused, VcsError::Failed { ran: true, .. }),
            "{refused:?}"
        );
        let now = c.view().unwrap();
        assert!(now.interrupted.is_none(), "{now:?}");
        assert!(now.stopped.is_none(), "{now:?}");
        assert_eq!(now.on.branch().map(|b| b.as_str()), Some("topic"));
        assert_eq!(id(d, "topic"), start);
    }

    #[test]
    fn a_branch_held_only_by_a_checkout_the_same_plan_switches_off_moves_back_under_another_key() {
        let (t, _) = fixture(false);
        let d = t.path();
        git(d, &["switch", "-q", "main"]);
        let topic = id(d, "topic");
        let c = open(d);
        let op = crate::op_state::OpId::new_now();
        let sp = crate::op_state::SavepointKey::Op(op.clone());
        let target = crate::op_state::SavepointKey::LandTarget(op);
        c.store()
            .file_savepoints(
                &sp,
                &[crate::vcs::SavepointFiling::checkout(
                    d,
                    &crate::git::handle::open(d).and_then(|c| c.view()).unwrap(),
                )],
            )
            .unwrap();
        c.store()
            .file_savepoints(
                &target,
                &[crate::vcs::SavepointFiling::Branch {
                    name: RawRefName::new("topic"),
                    tip: topic.clone(),
                }],
            )
            .unwrap();
        git(d, &["switch", "-q", "topic"]);
        commit_file(d, "t3", "three\n", "t3");
        let moved = id(d, "topic");
        let plan = c
            .store()
            .plan_restore(vec![
                crate::vcs::RestoreTarget {
                    key: target.clone(),
                    what: crate::vcs::RestoreWhat::Branch(RawRefName::new("topic")),
                    wrote: vec![moved.clone()],
                    own_stop: None,
                },
                crate::vcs::RestoreTarget {
                    key: sp.clone(),
                    what: crate::vcs::RestoreWhat::Checkout {
                        checkout: c.clone(),
                        seen: Box::new(c.view().unwrap()),
                        left: Some(crate::vcs::Attached::Branch(RawRefName::new("topic"))),
                    },
                    wrote: Vec::new(),
                    own_stop: None,
                },
            ])
            .unwrap();
        assert!(
            matches!(plan.lines[0], (crate::vcs::RestoreWhat::Checkout { .. }, _)),
            "the switch that frees the branch comes first: {:?}",
            plan.lines
        );
        assert!(
            matches!(&plan.lines[1].1, crate::vcs::RestoreLine::MoveBack { from, to }
                if *from == moved && *to == topic),
            "{:?}",
            plan.lines
        );
        c.store()
            .restore(plan, &crate::vcs::RestoreConsent::default())
            .unwrap();
        assert_eq!(
            c.view().unwrap().on.branch().map(|b| b.as_str()),
            Some("main")
        );
        assert_eq!(id(d, "topic"), topic);
    }

    /// `topic` filed under a starting state, moved by the op to a new tip, then
    /// `after`; the plan's line for `topic` alone, with `wrote` the op's tip.
    fn branch_line(after: impl FnOnce(&Path, &Path)) -> crate::vcs::RestoreLine {
        let (t, _) = fixture(false);
        let d = t.path();
        git(d, &["switch", "-q", "main"]);
        let topic = id(d, "topic");
        let c = open(d);
        let sp = crate::op_state::SavepointKey::Op(crate::op_state::OpId::new_now());
        c.store()
            .file_savepoints(
                &sp,
                &[crate::vcs::SavepointFiling::Branch {
                    name: RawRefName::new("topic"),
                    tip: topic,
                }],
            )
            .unwrap();
        git(d, &["branch", "-f", "topic", "main"]);
        let wrote = id(d, "topic");
        let elsewhere = t.path().join("elsewhere");
        after(d, &elsewhere);
        c.store()
            .plan_restore(vec![crate::vcs::RestoreTarget {
                key: sp.clone(),
                what: crate::vcs::RestoreWhat::Branch(RawRefName::new("topic")),
                wrote: vec![wrote],
                own_stop: None,
            }])
            .unwrap()
            .lines
            .remove(0)
            .1
    }

    #[test]
    fn a_branch_the_op_moved_held_by_another_checkout_cannot_be_moved_back() {
        let line = branch_line(|d, elsewhere| {
            git(
                d,
                &[
                    "worktree",
                    "add",
                    "-q",
                    &elsewhere.to_string_lossy(),
                    "topic",
                ],
            );
        });
        assert!(
            matches!(&line, crate::vcs::RestoreLine::CannotSwitchBack { branch, held_at }
                if branch.as_str() == "topic" && held_at.len() == 1),
            "{line:?}"
        );
    }

    #[test]
    fn a_branch_the_op_moved_that_is_gone_cannot_be_moved_back() {
        let line = branch_line(|d, _| {
            git(d, &["branch", "-q", "-D", "topic"]);
        });
        assert!(
            matches!(&line, crate::vcs::RestoreLine::CannotSwitchBack { held_at, .. }
                if held_at.is_empty()),
            "{line:?}"
        );
    }

    #[test]
    fn a_held_branch_at_a_tip_the_op_did_not_write_is_foreign() {
        let line = branch_line(|d, elsewhere| {
            git(
                d,
                &[
                    "worktree",
                    "add",
                    "-q",
                    &elsewhere.to_string_lossy(),
                    "topic",
                ],
            );
            commit_file(elsewhere, "x", "x\n", "theirs");
        });
        assert!(
            matches!(line, crate::vcs::RestoreLine::Foreign { .. }),
            "{line:?}"
        );
    }

    #[test]
    fn abort_keeps_an_ignored_file_in_its_cancels_way_before_clearing_it() {
        let (t, base) = fixture(true);
        let d = t.path();
        commit_file(d, "g", "topic\n", "t3");
        let c = open(d);
        let op = crate::op_state::OpId::new_now();
        let sp = crate::op_state::SavepointKey::Op(op.clone());
        let k = RecordKey::Op { op, n: 1 };
        c.store()
            .file_savepoints(
                &sp,
                &[crate::vcs::SavepointFiling::checkout(
                    d,
                    &crate::git::handle::open(d).and_then(|c| c.view()).unwrap(),
                )],
            )
            .unwrap();
        let seen = c.view().unwrap();
        let stopped = c
            .integrate(
                &seen,
                Integration::Replay {
                    onto: id(d, "main"),
                    from: base,
                    derived: DerivedContentPolicy::keep_target_side(),
                    key: k.clone(),
                },
            )
            .unwrap();
        assert!(matches!(stopped, Integrated::Stopped { .. }), "{stopped:?}");
        let exclude = git(d, &["rev-parse", "--git-path", "info/exclude"]);
        std::fs::write(d.join(exclude), "g\n").unwrap();
        std::fs::write(d.join("g"), "only copy\n").unwrap();
        let seen = c.view().unwrap();
        let plan = c
            .store()
            .plan_restore(vec![crate::vcs::RestoreTarget {
                key: sp.clone(),
                what: crate::vcs::RestoreWhat::Checkout {
                    checkout: c.clone(),
                    seen: Box::new(seen),
                    left: None,
                },
                wrote: Vec::new(),
                own_stop: Some(k.clone()),
            }])
            .unwrap();
        assert!(
            matches!(&plan.lines[0].1, crate::vcs::RestoreLine::Cancel { .. }),
            "{:?}",
            plan.lines
        );
        c.store()
            .restore(plan, &crate::vcs::RestoreConsent::default())
            .unwrap();
        assert_eq!(std::fs::read_to_string(d.join("g")).unwrap(), "topic\n");
        let kept = git(
            d,
            &["for-each-ref", "--format=%(objectname)", "refs/rwv/backup/"],
        );
        assert!(
            kept.lines().any(|b| {
                crate::test_env::command("git")
                    .args(["show", &format!("{b}:g")])
                    .current_dir(d)
                    .output()
                    .is_ok_and(|o| o.stdout == b"only copy\n")
            }),
            "no restore point holds the cleared file: {kept:?}"
        );
    }

    #[test]
    fn a_rewritten_bring_takes_the_branch_and_files_to_the_rewrite_the_record_names_only() {
        let (t, base) = fixture(false);
        let d = t.path();
        let k = key(10);
        let c = replayed(d, &base, &k);
        let (tip, _) = integrated(&c, &k);
        let changes = [crate::vcs::FileChange {
            path: "t2".to_owned(),
            content: Some(b"repinned\n".to_vec()),
        }];
        let rewrite = c
            .store()
            .write_commit(crate::vcs::NewCommit {
                tree: crate::vcs::TreeFrom::Changed {
                    of: tip.clone(),
                    changes: &changes,
                },
                parents: vec![id(d, "topic~1")],
                message: crate::vcs::MessageFrom::New("t2".to_owned()),
                authorship: crate::vcs::Authorship::Of(tip.clone()),
            })
            .unwrap();
        let to = crate::vcs::BringTo::Rewritten {
            to: rewrite.clone(),
            key: k.clone(),
        };
        let early = c.plan_bring(&c.view().unwrap(), to.clone());
        assert!(
            matches!(&early, Err(VcsError::Refused { refusal, .. }) if refusal.why == Why::Moved),
            "{early:?}"
        );
        c.store()
            .compose_rewrites(&k, &[(tip.clone(), Some(rewrite.clone()))], &rewrite)
            .unwrap();
        let plan = c.plan_bring(&c.view().unwrap(), to).unwrap();
        let brought = c.bring(plan, Some(&k)).unwrap();
        assert_eq!(id(d, "topic"), rewrite);
        assert_eq!(std::fs::read_to_string(d.join("t2")).unwrap(), "repinned\n");
        assert!(brought.view.edits.is_empty(), "{:?}", brought.view.edits);
        assert_eq!(integrated(&c, &k).0, rewrite, "the bring keeps the record");
    }

    #[test]
    fn a_rewritten_bring_killed_after_its_move_recovers_keeping_the_integrations_record() {
        let (t, base) = fixture(false);
        let d = t.path();
        let k = key(10);
        let c = replayed(d, &base, &k);
        let (tip, _) = integrated(&c, &k);
        let changes = [crate::vcs::FileChange {
            path: "t2".to_owned(),
            content: Some(b"repinned\n".to_vec()),
        }];
        let rewrite = c
            .store()
            .write_commit(crate::vcs::NewCommit {
                tree: crate::vcs::TreeFrom::Changed {
                    of: tip.clone(),
                    changes: &changes,
                },
                parents: vec![id(d, "topic~1")],
                message: crate::vcs::MessageFrom::New("t2".to_owned()),
                authorship: crate::vcs::Authorship::Of(tip.clone()),
            })
            .unwrap();
        c.store()
            .compose_rewrites(&k, &[(tip.clone(), Some(rewrite.clone()))], &rewrite)
            .unwrap();
        let marker = Marker::new(
            Operation::Rewritten,
            Some(k.clone()),
            Standpoint::of(&c.view().unwrap()),
            Intent::Advance {
                branch: crate::vcs::RawRefName::new("topic"),
                from: tip.clone(),
                to: rewrite.clone(),
            },
        );
        let private = super::super::bring::private_dir_of(d).unwrap();
        std::fs::write(
            private.join("rwv-marker"),
            serde_json::to_vec(&marker).unwrap(),
        )
        .unwrap();
        git(
            d,
            &["read-tree", "-m", "-u", tip.as_str(), rewrite.as_str()],
        );
        git(
            d,
            &[
                "update-ref",
                "refs/heads/topic",
                rewrite.as_str(),
                tip.as_str(),
            ],
        );
        let view = c.view().unwrap();
        assert!(view.interrupted.is_some());
        let r = c.recover(&view, RecoverHow::Resolve).unwrap();
        assert!(matches!(r, Recovered::Finished { .. }), "{r:?}");
        assert_eq!(
            integrated(&c, &k).0,
            rewrite,
            "the recover keeps the record"
        );
    }

    /// A replayed `topic` and a rewrite of its tip whose `t2` reads
    /// `repinned`, composed under its key; `edit` runs before the plan.
    fn rewritten_with(
        edit: impl FnOnce(&Path),
    ) -> (
        tempfile::TempDir,
        CommitId,
        Result<crate::vcs::Brought, VcsError>,
    ) {
        let (t, base) = fixture(false);
        let d = t.path();
        let k = key(10);
        let c = replayed(d, &base, &k);
        let (tip, _) = integrated(&c, &k);
        let changes = [crate::vcs::FileChange {
            path: "t2".to_owned(),
            content: Some(b"repinned\n".to_vec()),
        }];
        let rewrite = c
            .store()
            .write_commit(crate::vcs::NewCommit {
                tree: crate::vcs::TreeFrom::Changed {
                    of: tip.clone(),
                    changes: &changes,
                },
                parents: vec![id(d, "topic~1")],
                message: crate::vcs::MessageFrom::New("t2".to_owned()),
                authorship: crate::vcs::Authorship::Of(tip.clone()),
            })
            .unwrap();
        c.store()
            .compose_rewrites(&k, &[(tip, Some(rewrite.clone()))], &rewrite)
            .unwrap();
        edit(d);
        let to = crate::vcs::BringTo::Rewritten {
            to: rewrite.clone(),
            key: k.clone(),
        };
        let brought = c
            .plan_bring(&c.view().unwrap(), to)
            .and_then(|plan| c.bring(plan, Some(&k)));
        (t, rewrite, brought)
    }

    #[test]
    fn a_rewritten_bring_takes_a_path_already_at_the_rewrite_and_keeps_other_staged_edits() {
        let (t, rewrite, brought) = rewritten_with(|d| {
            std::fs::write(d.join("t2"), "repinned\n").unwrap();
            std::fs::write(d.join("f"), "staged\n").unwrap();
            git(d, &["add", "t2", "f"]);
        });
        let d = t.path();
        let brought = brought.unwrap();
        assert_eq!(id(d, "topic"), rewrite);
        assert_eq!(git(d, &["diff", "--cached", "--name-only"]), "f");
        assert_eq!(std::fs::read_to_string(d.join("f")).unwrap(), "staged\n");
        assert_eq!(
            brought
                .view
                .edits
                .iter()
                .map(|e| e.path.as_str())
                .collect::<Vec<_>>(),
            ["f"]
        );
    }

    #[test]
    fn a_rewritten_bring_refuses_a_path_edited_otherwise() {
        let (t, _, brought) = rewritten_with(|d| {
            std::fs::write(d.join("t2"), "mine\n").unwrap();
            git(d, &["add", "t2"]);
        });
        assert!(
            matches!(&brought, Err(VcsError::Refused { refusal, .. })
                if matches!(&refusal.why, Why::EditsHeld(held) if held.len() == 1 && held[0].path == "t2")),
            "{brought:?}"
        );
        assert_eq!(
            std::fs::read_to_string(t.path().join("t2")).unwrap(),
            "mine\n"
        );
    }

    #[test]
    fn a_replay_onto_a_history_with_nothing_in_common_reads_its_derived_paths() {
        let t = crate::tempdir().unwrap();
        let d = t.path();
        git(d, &["init", "-q", "-b", "main"]);
        git(d, &["config", "user.name", "t"]);
        git(d, &["config", "user.email", "t@t"]);
        commit_file(d, "m", "main\n", "m");
        git(d, &["switch", "-q", "--orphan", "topic"]);
        git(d, &["rm", "-q", "-rf", "--ignore-unmatch", "."]);
        commit_file(d, "t", "topic\n", "t");
        commit_file(d, "t2", "two\n", "t2");
        let c = open(d);
        let k = key(11);
        let seen = c.view().unwrap();
        let done = c
            .integrate(
                &seen,
                Integration::Replay {
                    onto: id(d, "main"),
                    from: id(d, "main"),
                    derived: DerivedContentPolicy::keep_target_side(),
                    key: k.clone(),
                },
            )
            .unwrap();
        assert!(matches!(done, Integrated::Done { .. }), "{done:?}");
        match c.store().record(&k).unwrap().and_then(|r| r.done) {
            Some(Outcome::Integrated {
                derived_resolved, ..
            }) => assert!(derived_resolved.is_empty()),
            other => panic!("{other:?}"),
        }
    }

    fn restore_marker(c: &Checkout, d: &Path, to: &CommitId, sp: &crate::op_state::SavepointKey) {
        let marker = Marker::new(
            Operation::Restore,
            None,
            Standpoint::of(&c.view().unwrap()),
            Intent::Restore {
                branch: Some(crate::vcs::RawRefName::new("topic")),
                to: to.clone(),
                cancel: false,
                savepoint: sp.to_string(),
                kept: None,
            },
        );
        let private = super::super::bring::private_dir_of(d).unwrap();
        std::fs::write(
            private.join("rwv-marker"),
            serde_json::to_vec(&marker).unwrap(),
        )
        .unwrap();
    }

    fn savepoint_at(c: &Checkout, d: &Path, at: &CommitId) -> crate::op_state::SavepointKey {
        let was = id(d, "HEAD");
        git(d, &["reset", "-q", "--hard", at.as_str()]);
        let sp = crate::op_state::SavepointKey::Op(crate::op_state::OpId::new_now());
        c.store()
            .file_savepoints(
                &sp,
                &[crate::vcs::SavepointFiling::checkout(
                    d,
                    &crate::git::handle::open(d).and_then(|c| c.view()).unwrap(),
                )],
            )
            .unwrap();
        git(d, &["reset", "-q", "--hard", was.as_str()]);
        sp
    }

    #[test]
    fn recover_finishes_a_restore_killed_after_its_marker_back_to_the_savepoint() {
        let (t, base) = fixture(false);
        let d = t.path();
        let c = open(d);
        let start = id(d, "topic");
        let sp = savepoint_at(&c, d, &base);
        restore_marker(&c, d, &base, &sp);
        std::fs::write(d.join("t2"), "typed after the kill\n").unwrap();
        let view = c.view().unwrap();
        assert!(view.interrupted.is_some());
        let r = c.recover(&view, RecoverHow::Resolve).unwrap();
        let Recovered::Finished { kept, .. } = r else {
            panic!("{r:?}")
        };
        assert_eq!(id(d, "topic"), base);
        assert!(c.view().unwrap().interrupted.is_none());
        assert!(!kept.is_empty(), "the tip left and the edit are kept");
        let held = git(
            d,
            &["for-each-ref", "--format=%(objectname)", "refs/rwv/backup/"],
        );
        let typed = held.lines().any(|b| {
            crate::test_env::command("git")
                .args(["show", &format!("{b}:t2")])
                .current_dir(d)
                .output()
                .is_ok_and(|o| String::from_utf8_lossy(&o.stdout) == "typed after the kill\n")
        });
        assert!(typed, "{held}");
        let tip_kept = held.lines().any(|b| {
            crate::test_env::command("git")
                .args(["merge-base", "--is-ancestor", start.as_str(), b])
                .current_dir(d)
                .status()
                .unwrap()
                .success()
        });
        assert!(tip_kept, "{held}");
    }

    #[test]
    fn recover_finishes_a_switch_back_killed_before_or_after_its_switch() {
        for switched in [false, true] {
            let (t, _) = fixture(false);
            let d = t.path();
            let c = open(d);
            let start = id(d, "topic");
            let sp = savepoint_at(&c, d, &start);
            git(d, &["switch", "-q", "main"]);
            restore_marker(&c, d, &start, &sp);
            if switched {
                git(d, &["switch", "-q", "topic"]);
            }
            let view = c.view().unwrap();
            assert!(view.interrupted.is_some(), "{switched}");
            let r = c.recover(&view, RecoverHow::Resolve).unwrap();
            assert!(matches!(r, Recovered::Finished { .. }), "{switched}: {r:?}");
            let after = c.view().unwrap();
            assert_eq!(
                after.on.branch().map(|b| b.as_str().to_owned()),
                Some("topic".to_owned()),
                "{switched}"
            );
            assert_eq!(id(d, "HEAD"), start);
            assert!(after.interrupted.is_none());
        }
    }

    #[test]
    fn a_core_concluded_merge_resumed_after_its_conflict_is_left_for_core_to_conclude() {
        let (t, _) = fixture(true);
        let d = t.path();
        let c = open(d);
        let k = key(12);
        let start = id(d, "topic");
        let with = id(d, "main");
        let stopped = c
            .integrate(
                &c.view().unwrap(),
                merge(
                    with.clone(),
                    MergeOrder::IncomingFirst,
                    Conclude::ByCore,
                    &k,
                ),
            )
            .unwrap();
        assert!(matches!(stopped, Integrated::Stopped { .. }), "{stopped:?}");
        std::fs::write(d.join("f"), "resolved\n").unwrap();
        git(d, &["add", "f"]);
        let resumed = c.resume(&c.view().unwrap()).unwrap();
        assert!(
            matches!(resumed, Resumed::Integration(Integrated::Composed { .. })),
            "{resumed:?}"
        );
        assert_eq!(
            id(d, "topic"),
            start,
            "resume committed a result core concludes"
        );
        let made = c
            .commit(&c.view().unwrap(), CommitWhat::Composed, "m", &[], Some(&k))
            .unwrap();
        let made = made.id.unwrap();
        assert_eq!(parents_of(d, &made).unwrap(), vec![with, start]);
    }

    #[test]
    fn a_core_concluded_copy_that_holds_no_change_concludes_with_no_commit_as_dropped() {
        let (t, base) = fixture(false);
        let d = t.path();
        git(d, &["switch", "-q", "-c", "other", base.as_str()]);
        commit_file(d, "t2", "two\n", "same as t2");
        let same = id(d, "HEAD");
        git(d, &["switch", "-q", "topic"]);
        let start = id(d, "topic");
        let c = open(d);
        let k = key(13);
        let composed = c
            .integrate(
                &c.view().unwrap(),
                Integration::Copy {
                    commits: vec![same.clone()],
                    mainline: None,
                    conclude: Conclude::ByCore,
                    key: k.clone(),
                },
            )
            .unwrap();
        assert!(
            matches!(composed, Integrated::Composed { .. }),
            "{composed:?}"
        );
        let made = c
            .commit(&c.view().unwrap(), CommitWhat::Composed, "x", &[], Some(&k))
            .unwrap();
        assert_eq!(made.id, None);
        assert_eq!(id(d, "topic"), start);
        assert!(made.view.stopped.is_none(), "{:?}", made.view.stopped);
        let (tip, rewrites) = integrated(&c, &k);
        assert_eq!(tip, start);
        assert_eq!(rewrites.map, vec![(same, None)]);
    }
}
