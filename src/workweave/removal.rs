//! Taking a whole workweave away. Everything that stands in it is judged
//! before the first write, and goes, is kept first, or stays as it was judged.

use super::*;
use crate::diagnosis::{Report, State};
use crate::records::BranchName;
use crate::vcs::{CommitId, NestedHolds, RestorePointMark};
use crate::whose::change::{CheckoutAt, RecordAt, RootAt, Thing, Words};
use crate::whose::facts::{Facts, Stands};
use crate::whose::readers::opened;
use crate::whose::removal::{Asked, CheckoutGoes, Removal, Said};
use crate::whose::{judge, said, Hold, Kept, Noted, Persons, Verdict};
use std::collections::{BTreeMap, BTreeSet};

/// The flags given that let go of what is asked about.
#[derive(Clone, Copy, Default)]
pub(crate) struct Discards {
    pub(crate) uncommitted: Option<DiscardUncommittedConsent>,
    pub(crate) unlanded: Option<DiscardUnlandedConsent>,
    pub(crate) unpublished: Option<DiscardUnpublishedConsent>,
    pub(crate) unrecognized: Option<DiscardUnrecognizedConsent>,
}

const UNCOMMITTED: &str = "--discard-uncommitted";
const UNLANDED: &str = "--discard-unlanded";
const UNPUBLISHED: &str = "--discard-unpublished";
const UNRECOGNIZED: &str = "--discard-unrecognized";

impl Discards {
    fn given(&self) -> Vec<&'static str> {
        crate::sync::given_flags(&[
            (UNCOMMITTED, self.uncommitted.is_some()),
            (UNLANDED, self.unlanded.is_some()),
            (UNPUBLISHED, self.unpublished.is_some()),
            (UNRECOGNIZED, self.unrecognized.is_some()),
        ])
    }

    fn said(&self) -> Said {
        Said {
            edits: self.uncommitted.is_some(),
            commits: self.unlanded.is_some(),
            repositories_inside: self.unpublished.is_some(),
            entries: self.unrecognized.is_some(),
        }
    }
}

/// Who takes a workweave away.
#[derive(Clone)]
pub(crate) enum Deleter {
    /// `rwv workweave delete`, which an op record in the workweave refuses.
    Operator,
    /// A landing not begun yet, which would retire it.
    Landing,
    /// The `land --retire` op that has just landed the workweave's branch
    /// into this one, against which its branches are judged. It holds its
    /// record there until its own cleanup phase, after the delete.
    RetiringOp(BranchName),
}

pub(crate) struct Removing<'a> {
    pub(crate) views: &'a crate::views::Views,
    pub(crate) primary: &'a Path,
    pub(crate) project: &'a ProjectName,
    pub(crate) name: &'a WorkweaveName,
    pub(crate) dir: &'a Path,
    pub(crate) discards: Discards,
    pub(crate) remote_deletes: &'a crate::deletion::RemoteDeletes,
    pub(crate) deleter: Deleter,
}

/// Everything that goes, each thing with what is to become of it.
struct Judged {
    plan: Removal,
    facts: Facts,
    words: Words,
    verdicts: BTreeMap<Thing, Verdict>,
}

impl Judged {
    fn of(plan: Removal, facts: Facts, words: Words) -> Self {
        let changes = plan.changes();
        let verdicts = judge(&facts, &changes, &words);
        let things = changes.iter().map(crate::whose::change::Change::thing);
        Self {
            verdicts: things.zip(verdicts).collect(),
            plan,
            facts,
            words,
        }
    }

    fn checkout(&self, goes: &CheckoutGoes) -> &Verdict {
        &self.verdicts[&Thing::Checkout(goes.at.clone())]
    }

    fn stands(&self, goes: &CheckoutGoes) -> Option<&Stands> {
        self.facts
            .state
            .of(&goes.at)
            .ok()
            .map(|state| &state.stands)
    }

    /// Each root entry with what is to become of it.
    fn entries(&self) -> impl Iterator<Item = (&str, &Verdict)> {
        self.verdicts
            .iter()
            .filter_map(|(thing, verdict)| match thing {
                Thing::Entry(at) => Some((at.name.as_str(), verdict)),
                _ => None,
            })
    }

    /// Whether what a remote has of anything that goes was to be told.
    fn asked_of_remotes(&self) -> bool {
        self.facts.at_remote.all().next().is_some()
    }

    /// Whether a branch stays that may have landed since its remotes were asked.
    fn waits_for_remotes(&self) -> bool {
        self.verdicts.values().any(|verdict| {
            let held = verdict.held().map(|(by, _)| by).unwrap_or_default();
            held.iter()
                .any(|hold| matches!(hold, Hold::NotLanded { .. }))
        })
    }
}

/// What a removal is refused over: the lines judged of a repo's state, and
/// each other thing in its own words.
#[derive(Default)]
struct Refused {
    report: Report,
    said: Vec<(RefusalKind, String)>,
}

impl Refused {
    fn say(&mut self, kind: RefusalKind, text: String) {
        self.said.push((kind, text));
    }

    fn count(&self) -> usize {
        self.said.len() + self.report.lines().len()
    }

    /// What holds it comes before the words that let it go.
    fn into_report(self) -> Result<Report, anyhow::Error> {
        let kind = self.said.first().map(|(kind, _)| *kind);
        let said = self.said.into_iter().map(|(_, text)| text);
        let texts = said.chain(self.report.notes().iter().cloned());
        if let Some(kind) = kind.filter(|_| self.report.is_empty()) {
            let texts: Vec<String> = texts.collect();
            return Err(crate::refusal::refusal(kind, texts.join("\n")));
        }
        let mut report = Report::default();
        let lines = self.report.lines().iter().cloned();
        lines.for_each(|line| report.add(line));
        texts.for_each(|text| report.note(text));
        Ok(report)
    }
}

impl Removing<'_> {
    /// The line that does it again with `adding`. It repeats every flag this
    /// run was given, since one dropped brings back the refusal it waived.
    fn again(&self, adding: &[&'static str]) -> String {
        let flags = crate::diagnosis::flags_after(&[&self.discards.given()[..], adding].concat());
        match self.deleter {
            Deleter::Operator | Deleter::RetiringOp(_) => {
                delete_line(self.primary, self.project, self.name, &flags)
            }
            // A landing not begun takes no word.
            Deleter::Landing => crate::workspace::rwv_line(self.dir, "land --retire"),
        }
    }

    fn is_projects(&self, at: &CheckoutAt) -> bool {
        at.0 == project_dir(self.dir, self.project)
    }

    fn label(&self, at: &CheckoutAt) -> String {
        said::below(self.dir, &at.0)
    }

    fn is_listed(&self, dir: &Path) -> bool {
        let rel = dir.strip_prefix(self.dir).unwrap_or(dir);
        load_manifest(self.dir, self.project)
            .is_ok_and(|m| m.iter_repo_paths().any(|member| member.as_path() == rel))
    }

    /// The weave's own clone of the checkout `at`.
    fn clone_of(&self, at: &CheckoutAt) -> PathBuf {
        self.primary
            .join(at.0.strip_prefix(self.dir).unwrap_or(&at.0))
    }

    fn asked<'b>(
        &'b self,
        vcs: &'b dyn Vcs,
        roots: &'b (RootAt, RootAt),
        feature: Option<(BranchName, BranchName)>,
    ) -> Asked<'b> {
        Asked {
            vcs,
            primary: &roots.0,
            project: self.project,
            workweave: Some(&roots.1),
            feature,
            remote_deletes: self.remote_deletes,
            goes_as_fetched: self.discards.unpublished.is_some(),
        }
    }

    fn roots(&self) -> (RootAt, RootAt) {
        (RootAt(self.primary.into()), RootAt(self.dir.into()))
    }

    /// What the stores nested in each checkout hold, read before they are judged:
    /// their removal lets go of this and of nothing put there since.
    fn nested(&self, plan: &Removal) -> HashMap<PathBuf, Vec<NestedHolds>> {
        let vcs = project_vcs();
        let mut found = HashMap::new();
        for goes in &plan.checkouts {
            let at = &goes.at.0;
            // What cannot be read is told so where it is judged.
            let _ = self.views.checkout(vcs.as_ref(), at);
            let linked_to = resolved_worktree_parent(vcs.as_ref(), self.views, at, at);
            let is_the_weaves = linked_to == CanonicalPath::of(&self.clone_of(&goes.at));
            if let Ok(stores) = stores_in(vcs.as_ref(), at, !is_the_weaves) {
                let holds = crate::vcs::read_each(vcs.as_ref(), at, &stores);
                found.insert(at.clone(), holds);
            }
        }
        found
    }

    fn of_this_verb(&self, judging: crate::diagnosis::Judging) -> crate::diagnosis::Judging {
        match self.deleter {
            Deleter::Operator | Deleter::RetiringOp(_) => judging
                .by_verb("workweave delete")
                .given(&self.discards.given())
                .bind("<ww>", self.name)
                .bind("<project>", self.project),
            Deleter::Landing => judging,
        }
    }

    fn refuse_held(&self, judged: &Judged) -> anyhow::Result<()> {
        let mut refused = Refused::default();
        for goes in &judged.plan.checkouts {
            if let Some((by, unknown)) = judged.checkout(goes).held() {
                self.say_held(&mut refused, judged, goes, by, unknown)?;
            }
        }
        self.say_entries(&mut refused, judged);
        refused.into_report()?.into_result()
    }

    /// Whatever holds it refuses, also where nothing has words of its own for it.
    fn say_held(
        &self,
        refused: &mut Refused,
        judged: &Judged,
        goes: &CheckoutGoes,
        by: &[Hold],
        unknown: &[crate::whose::Doubt],
    ) -> anyhow::Result<()> {
        let before = refused.count();
        self.say_checkout(refused, judged, goes, by)?;
        self.say_unread(refused, judged, goes, unknown);
        if refused.count() == before {
            refused.say(
                RefusalKind::CheckoutBusy,
                format!(
                    "{}: {}, and no word lets go of all of it",
                    self.label(&goes.at),
                    said::holds(&goes.at.0, by).join(", ")
                ),
            );
        }
        Ok(())
    }

    fn say_unread(
        &self,
        refused: &mut Refused,
        judged: &Judged,
        goes: &CheckoutGoes,
        unknown: &[crate::whose::Doubt],
    ) {
        let Some(doubts) = said::doubts(unknown) else {
            return;
        };
        let again = self.again(&[]);
        let said = match judged.stands(goes) {
            None => self.repair(goes, &doubts),
            Some(Stands::Missing { .. }) => {
                let clone = self.clone_of(&goes.at);
                let remove = crate::vcs::Action::RemoveCheckout("<worktree>");
                let remove = crate::vcs::spelled_in(project_vcs().as_ref(), remove, &clone)
                    .replace("<worktree>", &crate::workspace::quoted(&goes.at.0));
                format!("{doubts}\n`{remove}` drops that unread, then `{again}`")
            }
            Some(_) => self.unread(&doubts),
        };
        refused.say(RefusalKind::UnreadableStatus, said);
    }

    fn unread(&self, doubts: &str) -> String {
        format!(
            "{doubts}\nWhat only it holds cannot be told, and no word lets it go. Mend it or move \
             it out, then `{}`",
            self.again(&[])
        )
    }

    fn repair(&self, goes: &CheckoutGoes, why: &str) -> String {
        let clone = self.clone_of(&goes.at);
        let [at, home] = [&goes.at.0, &clone].map(|path| crate::workspace::quoted(path));
        format!(
            "{why}\nWhether its files are anywhere else cannot be told. `git -C {home} \
             worktree repair {at}` links it to its clone again, where that still lists it; else \
             move the folder out. Then `{}`",
            self.again(&[])
        )
    }

    fn say_checkout(
        &self,
        refused: &mut Refused,
        judged: &Judged,
        goes: &CheckoutGoes,
        by: &[Hold],
    ) -> anyhow::Result<()> {
        let (label, dir) = (self.label(&goes.at), &goes.at.0);
        let clone = self.clone_of(&goes.at);
        let again = self.again(&[]);
        match judged.stands(goes) {
            Some(Stands::Linked { .. }) => {
                self.say_linked(refused, judged, &label, dir, &clone, by)?;
            }
            Some(Stands::LinkedElsewhere { store }) => {
                let holds = said::holds(dir, by).join("\n  ");
                refused.say(
                    RefusalKind::StandaloneInWorkweave,
                    format!(
                        "{label}: a checkout of another clone, {store}, stands there, and rwv \
                         keeps nothing in that one. Only this checkout holds:\n  {holds}\nCommit it \
                         in that clone, or move the checkout out of the workweave, then `{again}`"
                    ),
                );
            }
            Some(Stands::Link { to })
                if by.iter().any(|hold| matches!(hold, Hold::FolderMissing(_))) =>
            {
                let record = judged.facts.gone_record.of(&goes.at).ok();
                let holds = record.map(said::recorded).unwrap_or_default().join(", ");
                let meant = match self.deleter {
                    Deleter::Landing => format!(", then `{again}`"),
                    Deleter::Operator | Deleter::RetiringOp(_) => format!(
                        ". Or say that it is meant to be gone, and have that kept in a restore \
                         point: `{}`",
                        self.again(&[UNCOMMITTED])
                    ),
                };
                refused.say(
                    RefusalKind::WorkweaveDrift,
                    format!(
                        "{label}: a link to {} stands there, but its clone's record of the \
                         checkout still has {holds}. Put the files back in the link's place{meant}",
                        to.display()
                    ),
                );
            }
            Some(Stands::Missing { .. } | Stands::Link { .. }) => {
                self.say_missing(refused, &label, dir, &clone, by);
            }
            Some(Stands::NoRepository) => refused.say(
                RefusalKind::UnreadableStatus,
                self.repair(
                    goes,
                    &format!("{label}: it has no link to its clone any more"),
                ),
            ),
            Some(Stands::StoreGone { store }) => refused.say(
                RefusalKind::UnreadableStatus,
                format!(
                    "{label}: the clone it is a checkout of is gone, {store}. Bring that back, or \
                     move the folder out, then `{again}`"
                ),
            ),
            Some(Stands::CloneInstead { .. } | Stands::HomeOf { .. }) => {
                let holds = said::holds(dir, by).join("\n  ");
                refused.say(
                    RefusalKind::StandaloneInWorkweave,
                    format!(
                        "{label}: a clone of its own stands in the checkout's place, and no \
                         restore point outlives it. Only there:\n  {holds}\nMove the clone out of \
                         the workweave, then `{again}`"
                    ),
                );
            }
            None => {}
        }
        Ok(())
    }

    fn say_missing(
        &self,
        refused: &mut Refused,
        label: &str,
        dir: &Path,
        clone: &Path,
        by: &[Hold],
    ) {
        let [at, home] = [dir, clone].map(crate::workspace::quoted);
        let again = self.again(&[]);
        if by.iter().any(|hold| matches!(hold, Hold::Locked { .. })) {
            return refused.say(
                RefusalKind::LockedCheckout,
                self.locked(label, dir, clone, "its folder is gone, and it is locked"),
            );
        }
        if by.iter().any(|hold| matches!(hold, Hold::FolderMissing(_))) {
            let vcs = project_vcs();
            let has_its_branch = self.views.store(vcs.as_ref(), clone).is_ok_and(|store| {
                let held = store.registration(dir).and_then(|r| r.holds.clone());
                held.is_none_or(|branch| store.tip(&branch).is_some())
            });
            let updates = self.is_listed(dir) && has_its_branch;
            let back = match updates {
                true => format!(
                    "Have it back with `{}`",
                    crate::workspace::rwv_line(self.dir, "update")
                ),
                false => format!(
                    "Make the folder {} again, then run `git -C {home} worktree repair` and `git \
                     -C {at} restore .`",
                    dir.display()
                ),
            };
            let meant = match self.deleter {
                Deleter::Operator | Deleter::RetiringOp(_) => format!(
                    ". Or say that it is meant to be gone, and have that kept in a restore point: \
                     `{}`",
                    self.again(&[UNCOMMITTED])
                ),
                Deleter::Landing => format!(", then `{again}`"),
            };
            return refused.say(
                RefusalKind::WorkweaveDrift,
                format!(
                    "{label}: its folder is gone, but its clone still has the commit and the \
                     changes marked for the next one. {back}{meant}"
                ),
            );
        }
        let holds = said::holds(dir, by).join("\n  ");
        refused.say(
            RefusalKind::DroppedRepoHasUniqueCommits,
            format!(
                "{label}: its folder is gone, and only its clone's record of it holds:\n  {holds}"
            ),
        );
        self.say_repositories_word(refused, by);
    }

    fn locked(&self, label: &str, dir: &Path, clone: &Path, why: &str) -> String {
        let vcs = project_vcs();
        let action = crate::vcs::Action::UnlockCheckout("<worktree>");
        let unlock = crate::vcs::spelled_in(vcs.as_ref(), action, clone)
            .replace("<worktree>", &crate::workspace::quoted(dir));
        format!(
            "{label}: {why}. `{unlock}` unlocks it, then `{}`",
            self.again(&[])
        )
    }

    fn say_linked(
        &self,
        refused: &mut Refused,
        judged: &Judged,
        label: &str,
        dir: &Path,
        clone: &Path,
        by: &[Hold],
    ) -> anyhow::Result<()> {
        let vcs = project_vcs();
        let vcs = vcs.as_ref();
        let at = JudgedCheckout::here(label, dir);
        let at = match self.is_listed(dir) || dir == project_dir(self.dir, self.project) {
            true => at,
            false => at.unlisted(),
        };
        if by.iter().any(|hold| matches!(hold, Hold::Stopped(_))) {
            let judging = at.held_by_operation(vcs, self.views)?;
            let view = self.views.checkout(vcs, dir)?;
            let cut_short = view.interrupted.as_ref();
            let ends_it = cut_short.map(|cut| crate::vcs::recovering_verb(cut, dir));
            let ends_it = ends_it.or_else(|| {
                let carries_on = crate::consent_lines::merge_edited_drift(dir);
                view.carry_resumes().then(|| format!("`{carries_on}`"))
            });
            let ended = match ends_it.filter(|_| judging.is_none()) {
                Some(ends_it) => format!(
                    "in {}, {ends_it} ends it; once that has ended",
                    self.dir.display()
                ),
                None => "once that has ended".to_owned(),
            };
            let judged = judging.map(|judging| self.of_this_verb(judging).judge(vcs));
            refused.report.extend(judged);
            self.note_once(refused, format!("{ended}, `{}`", self.again(&[])));
            return Ok(());
        }
        let mut rest = Vec::new();
        let mut edits = BTreeSet::new();
        let mut hidden = Vec::new();
        for hold in by {
            match hold {
                Hold::Edit {
                    at,
                    seen: crate::whose::Seen::Hidden,
                } => hidden.push(at.path.clone()),
                Hold::Edit { at, .. } | Hold::Unsettled(at) => drop(edits.insert(at.path.clone())),
                Hold::Region(at) | Hold::Pin(at) => drop(edits.insert(at.file.path.clone())),
                Hold::Commit(..) | Hold::Inside(..) => rest.push(hold.clone()),
                Hold::Locked { reason } => {
                    let why = match reason.is_empty() {
                        true => "it is locked".to_owned(),
                        false => format!("it is locked ({reason})"),
                    };
                    refused.say(
                        RefusalKind::LockedCheckout,
                        self.locked(label, dir, clone, &why),
                    );
                }
                Hold::PlaceOf(_) => {
                    let link =
                        crate::vcs::link_on_the_way(dir).unwrap_or_else(|| dir.to_path_buf());
                    refused.say(
                        RefusalKind::CloneTopology,
                        format!(
                            "{label}: {}, so the checkout stands elsewhere. Take the link away, \
                             then `{}`",
                            crate::vcs::a_link_stands(&link),
                            self.again(&[])
                        ),
                    );
                }
                other => refused.say(
                    RefusalKind::CheckoutBusy,
                    format!(
                        "{label}: {}",
                        said::holds(dir, std::slice::from_ref(other)).join(", ")
                    ),
                ),
            }
        }
        let is_judged = |report: &Report| report.lines().iter().any(|line| line.repo() == label);
        if !(edits.is_empty() && hidden.is_empty()) && !is_judged(&refused.report) {
            let counted = |edit: &crate::vcs::Edit| edits.contains(&edit.path);
            let found = at.read(vcs, self.views, Counting::Where(&counted))?;
            let held = found.held(vcs, self.views)?;
            let seen = self.views.checkout(vcs, dir)?;
            let shown: Vec<_> = seen.edits.iter().filter(|e| counted(e)).cloned().collect();
            let state = held.as_ref().map(|judging| judging.judged_state());
            let held = held.map(|judging| match state {
                Some(State::EditsDriftLeftInPlace) if found.drifted() => {
                    judging.elsewhere(self.dir)
                }
                Some(State::EditsDriftLeftInPlace) => judging.listing(found.edits()),
                Some(State::EditsMovedAndEdited) => judging.elsewhere(self.dir),
                _ => judging,
            });
            let is_moved = matches!(
                state,
                Some(State::EditsDriftLeftInPlace | State::EditsMovedAndEdited)
            );
            if is_moved && !matches!(self.deleter, Deleter::Landing) {
                self.note_once(
                    refused,
                    format!(
                        "`{}` keeps these edits as a restore point and removes the workweave",
                        self.again(&[UNCOMMITTED])
                    ),
                );
            }
            let judging = held.unwrap_or_else(|| {
                at.placed(crate::uncommitted::dirty(
                    vcs, self.views, label, dir, &shown,
                ))
            });
            let is_told = |path| format!("{path} (git is told not to look at it)");
            let judging = self.of_this_verb(judging.listing(hidden.iter().map(is_told)));
            refused.report.add(judging.judge(vcs));
            let uncompared = self.views.uncompared(vcs, dir, &hidden)?;
            for (mark, paths) in [
                (crate::vcs::Unseen::AssumedUnchanged, &uncompared.assumed),
                (crate::vcs::Unseen::OutsideCheckout, &uncompared.skipped),
            ] {
                let paths: Vec<String> = paths
                    .iter()
                    .map(|path| crate::path_spelling::command_word(Path::new(path)))
                    .collect();
                let again = crate::vcs::Action::CompareAgain {
                    paths: &["<paths>"],
                    mark,
                };
                if !paths.is_empty() {
                    let line = crate::vcs::spelled_in(vcs, again, dir);
                    let line = line.replace("<paths>", &paths.join(" "));
                    refused
                        .report
                        .note(format!("`{line}` has git look at it again"));
                }
            }
        }
        if rest.iter().any(|hold| matches!(hold, Hold::Commit(..))) {
            match judge_detached(vcs, self.views, label.to_owned(), dir)? {
                Some(judged) => refused.report.add(judged),
                None => refused.say(
                    RefusalKind::DroppedRepoHasUniqueCommits,
                    format!(
                        "{label}: only it holds {}",
                        said::holds(dir, &rest).join(", ")
                    ),
                ),
            }
            self.note_once(
                refused,
                format!(
                    "`{}` keeps these commits as a restore point and removes the workweave",
                    self.again(&[UNLANDED])
                ),
            );
        }
        rest.retain(|hold| matches!(hold, Hold::Inside(..)));
        self.say_repositories(refused, judged, label, dir, &rest);
        Ok(())
    }

    fn note_once(&self, refused: &mut Refused, note: String) {
        if !refused.report.notes().contains(&note) {
            refused.report.note(note);
        }
    }

    /// What only each repository of `by` holds, and why a remote of its that is
    /// on this machine doesn't count.
    fn said_inside(&self, judged: &Judged, base: &Path, by: &[Hold]) -> Vec<String> {
        let vcs = project_vcs();
        let mut run = crate::vcs::RunRemoves::default();
        run.add(self.dir);
        let inside = judged.facts.inside.all().flat_map(|inside| &inside.0);
        let stores: BTreeMap<_, _> = inside.map(|(at, it)| (at, &it.store)).collect();
        stores.values().for_each(|store| run.add(&store.0));
        let said = |hold: &Hold| {
            let Hold::Inside(at, held) = hold else {
                return String::new();
            };
            let is_a_commit = |hold: &Hold| matches!(hold, Hold::Commit(..));
            let store = stores.get(at).filter(|_| held.iter().any(is_a_commit));
            let left = store.and_then(|store| {
                let store = opened(vcs.as_ref(), store, Some(&at.0)).ok()?;
                crate::vcs::RemotesLeft::read(&store, Some(&run)).ok()
            });
            let lost = left.into_iter().flat_map(|left| left.lost);
            let lost = lost.map(|lost| format!("; {}", lost.said));
            said::inside(base, at, held) + &lost.collect::<String>()
        };
        by.iter().map(said).collect()
    }

    /// The repositories inside `base` that hold what is nowhere else.
    fn say_repositories(
        &self,
        refused: &mut Refused,
        judged: &Judged,
        label: &str,
        base: &Path,
        by: &[Hold],
    ) {
        if by.is_empty() {
            return;
        }
        let is_unconfirmed = |hold: &Hold| matches!(hold, Hold::Unconfirmed { .. });
        let kind = match by.iter().any(|hold| any_inside(hold, &is_unconfirmed)) {
            true => RefusalKind::RemotesUnconfirmed,
            false => RefusalKind::DroppedRepoHasUniqueCommits,
        };
        let holds = self.said_inside(judged, base, by).join("\n  ");
        refused.say(
            kind,
            format!(
                "{label}: a repository inside goes with it, and holds what no remote that stays \
                 is known to have:\n  {holds}\nPublish it, or move the repository out, then `{}`",
                self.again(&[])
            ),
        );
        self.say_repositories_word(refused, by);
    }

    fn say_repositories_word(&self, refused: &mut Refused, by: &[Hold]) {
        let is_covered = |hold: &Hold| {
            matches!(
                hold,
                Hold::Edit { .. } | Hold::Commit(..) | Hold::Unconfirmed { .. }
            )
        };
        if by.iter().any(|hold| any_inside(hold, &is_covered)) {
            self.note_once(
                refused,
                format!(
                    "`{}` lets it go for good, with no restore point",
                    self.again(&[UNPUBLISHED])
                ),
            );
        }
    }

    /// The root entries that nothing declares, and the repositories in those
    /// that are declared.
    fn say_entries(&self, refused: &mut Refused, judged: &Judged) {
        let mut undeclared = Vec::new();
        let mut inside = Vec::new();
        for (name, verdict) in judged.entries() {
            let Some((by, unknown)) = verdict.held() else {
                continue;
            };
            if let Some(doubts) = said::doubts(unknown) {
                refused.say(RefusalKind::UnreadableStatus, self.unread(&doubts));
            }
            let mut found = by.to_vec();
            found.retain(|hold| matches!(hold, Hold::Inside(..)));
            if found.len() < by.len() {
                undeclared.push(name.to_owned());
                inside.extend(self.said_inside(judged, self.dir, &found));
            } else {
                self.say_repositories(refused, judged, name, self.dir, &found);
            }
        }
        if undeclared.is_empty() {
            return;
        }
        let only_there = match inside.is_empty() {
            true => String::new(),
            false => format!(
                "\nRepositories in them hold what no remote that stays is known to have:\n  {}",
                inside.join("\n  ")
            ),
        };
        let (moved_aside, others): (Vec<_>, Vec<_>) = undeclared
            .iter()
            .map(|name| self.dir.join(name))
            .partition(|at| is_replaced(at));
        let moved_aside: String = moved_aside
            .iter()
            .map(|at| {
                format!(
                    "\n`rwv doctor --fix` moved a full clone aside to {}. Once you need nothing in \
                     it, delete it.",
                    at.display()
                )
            })
            .collect();
        let declare = match others.is_empty() {
            true => "",
            false => {
                "\n  - `rwv workweave set-disposable <path>...` declares paths this project's \
                 workweaves lose without asking"
            }
        };
        refused.say(
            RefusalKind::UnrecognizedRootEntries,
            format!(
                "workweave `{}` ({}) holds {} that nothing declares disposable: \
                 {}.{only_there}{moved_aside}\nNothing was removed. Either:\n  - move what you want \
                 to keep, then `{}`\n  - `{}` removes all of it, with no backup{declare}",
                self.name,
                self.dir.display(),
                entry_count(undeclared.len()),
                listed_entries(&undeclared),
                self.again(&[]),
                self.again(&[UNRECOGNIZED]),
            ),
        );
    }
}

/// A removal nothing holds, and what it goes by.
pub(crate) struct Settled<'a> {
    judged: Judged,
    nested: HashMap<PathBuf, Vec<NestedHolds>>,
    rule: Option<crate::deletion::Rule<'a>>,
    feature: Option<(BranchName, BranchName)>,
    lost_operation: Option<crate::op_state::OwnerRecord>,
    stands: bool,
}

impl<'a> Removing<'a> {
    /// Ask of everything that would go, and take nothing. Its place on disk is
    /// known: whoever comes by a name asks the registry first
    /// ([`delete_workweave`]), and a retire has round-tripped the marker.
    pub(crate) fn settle(&self) -> anyhow::Result<Settled<'a>> {
        let (views, dir, project) = (self.views, self.dir, self.project);
        let vcs = project_vcs();
        let vcs = vcs.as_ref();
        if let Some(trash) = crate::trash::beside(dir) {
            crate::trash::empty(&trash)
                .with_context(|| format!("failed to empty {}", trash.display()))?;
        }
        let stands = dir.exists();
        // Refused whatever is let go, except an operation whose project checkout
        // is gone: abort cannot restore that, so the workweave's end is its end.
        let mut lost_operation = None;
        if stands && matches!(self.deleter, Deleter::Operator) {
            lost_operation = operation_lost_its_project_checkout(dir)?;
            if lost_operation.is_none() {
                crate::op_state::check_no_op_in_progress(&[dir])?;
            }
        }
        let feature = standing_feature_of(views, self.primary, project, dir)?;
        let feature = feature.map(|(branch, recorded)| match &self.deleter {
            Deleter::RetiringOp(landed_into) => (branch, landed_into.clone()),
            Deleter::Operator | Deleter::Landing => (branch, recorded),
        });
        let roots = self.roots();
        let asked = self.asked(vcs, &roots, feature.clone());
        let what = format!("workweave `{}`", self.name);
        let open = |to| match stands {
            true => open_for_removal(dir, to, &what, &self.again(&[])),
            false => Ok(()),
        };
        open(Opened::ToRead)?;
        let plan = Removal::planned(views, &asked)?;
        let nested = self.nested(&plan);
        let facts = plan.facts(views, &asked);
        let mut words = plan.words(&self.discards.said(), &facts);
        let is_meant = |goes: &&CheckoutGoes| {
            let cut = cut_short_at(vcs, views, &self.clone_of(&goes.at), &goes.at.0);
            lost_operation.is_some() || cut.is_ok_and(|cut| cut.is_some())
        };
        let meant = plan.checkouts.iter().filter(is_meant);
        words
            .records
            .extend(meant.map(|goes| RecordAt::Checkout(goes.at.clone())));
        let mut judged = Judged::of(plan, facts, words);
        self.refuse_held(&judged)?;

        let mut rule = match feature.clone() {
            Some((branch, target)) => Some(crate::deletion::Rule::over(
                views,
                crate::deletion::Request {
                    primary: self.primary,
                    project,
                    branch,
                    target,
                    discard_unlanded: self.discards.unlanded,
                    remote_deletes: self.remote_deletes,
                    verb: match self.deleter {
                        Deleter::Operator => "workweave delete",
                        Deleter::Landing | Deleter::RetiringOp(_) => "land",
                    },
                },
                &judged.plan,
            )?),
            None => None,
        };
        let mut asked_one = self.discards.unpublished.is_none() && judged.asked_of_remotes();
        if let Some(rule) = &mut rule {
            if judged.waits_for_remotes() || self.remote_deletes.any() {
                asked_one = true;
                rule.ask_remotes(views)?;
                let Judged {
                    mut plan,
                    mut facts,
                    words,
                    ..
                } = judged;
                plan.branches_again(views, &asked, &mut facts)?;
                let branches = plan.words(&self.discards.said(), &facts);
                let words = Words {
                    refs: branches.refs,
                    remote_tips: branches.remote_tips,
                    ..words
                };
                judged = Judged::of(plan, facts, words);
            }
        }
        if stands && asked_one {
            self.judge_entries_since(&self.asked(vcs, &roots, None), &mut judged)?;
        }
        open(Opened::ToEmpty)?;
        Ok(Settled {
            judged,
            nested,
            rule,
            feature,
            lost_operation,
            stands,
        })
    }

    pub(crate) fn take_away(&self, settled: Settled<'a>) -> anyhow::Result<WorkweaveDeletion> {
        let Settled {
            judged,
            nested,
            rule,
            feature,
            lost_operation,
            stands,
        } = settled;
        let (views, dir) = (self.views, self.dir);
        self.begin(feature.as_ref(), stands)?;
        let mut done = Discarded::default();
        if self.discards.unpublished.is_some() && judged.asked_of_remotes() {
            done.gone.push(
                "what a remote elsewhere has of the repositories inside is told as last fetched"
                    .to_owned(),
            );
        }
        self.take_checkouts(&judged, &nested, &mut done)?;
        crate::test_pause::point("workweave-delete-checkouts-gone");
        if let Some(record) = &lost_operation {
            release_leases_of(record, dir);
            let mut all = judged.plan.checkouts.iter();
            if all.any(|goes| matches!(judged.stands(goes), Some(Stands::Missing { .. }))) {
                done.gone.push(
                    "the record of a missing folder went unasked, as this ends the operation that \
                     stood here, too"
                        .to_owned(),
                );
            }
        }
        if stands {
            self.empty_the_root(&judged, &mut done)?;
        }
        let rule = rule
            .map(|rule| rule.take(views, &judged.plan, &judged.verdicts))
            .transpose()?;
        if stands {
            remove_tree_outlasting_child_handles(dir)?;
        }
        self.forget()?;
        views.waited();
        Ok(WorkweaveDeletion {
            discarded: done,
            rule,
        })
    }

    /// Judge what came to the root while remotes were asked, too.
    fn judge_entries_since(&self, asked: &Asked, judged: &mut Judged) -> anyhow::Result<()> {
        let mut plan = Removal::planned(self.views, asked)?;
        plan.checkouts.clear();
        let known = &judged.plan.entries;
        plan.entries.retain(|name| !known.contains(name));
        if plan.entries.is_empty() {
            return Ok(());
        }
        let facts = plan.facts(self.views, asked);
        let words = plan.words(&self.discards.said(), &facts);
        let since = Judged::of(plan, facts, words);
        self.refuse_held(&since)?;
        let entries = since.verdicts.into_iter();
        let entries = entries.filter(|(thing, _)| matches!(thing, Thing::Entry(_)));
        judged.verdicts.extend(entries);
        Ok(())
    }

    /// The first writes: what a workweave made of the branch again takes in
    /// from, the note by which a delete cut short is known, and another parent
    /// for the workweaves made out of this one, while its marker still names its
    /// own.
    fn begin(
        &self,
        feature: Option<&(BranchName, BranchName)>,
        stands: bool,
    ) -> anyhow::Result<()> {
        if !stands {
            return Ok(());
        }
        let vcs = project_vcs();
        if let Some((branch, _)) = feature {
            let checkout = project_dir(self.dir, self.project);
            let took_in =
                crate::alignment::took_in(vcs.as_ref(), self.views, &checkout, branch.as_str())?;
            let clone = project_dir(self.primary, self.project);
            let branch = branch.as_str();
            crate::alignment::record_took_in(vcs.as_ref(), self.views, &clone, branch, &took_in)?;
        }
        let named = feature.map(|(branch, target)| format!("{branch}\n{target}\n"));
        crate::state_file::StateFile::DeleteJournal
            .in_dir(self.dir)
            .publish(named.unwrap_or_default().as_bytes())?;
        adopt_children_of(self.views, self.dir, self.primary, self.project);
        Ok(())
    }

    /// Take away each checkout as it was judged, the project's last: a retire goes
    /// on from what that one holds, so it stays while a member's does.
    fn take_checkouts(
        &self,
        judged: &Judged,
        nested: &HashMap<PathBuf, Vec<NestedHolds>>,
        done: &mut Discarded,
    ) -> anyhow::Result<()> {
        let all = &judged.plan.checkouts;
        let (projects, members): (Vec<_>, Vec<_>) =
            all.iter().partition(|goes| self.is_projects(&goes.at));
        let (mut failed, mut moved) = (0, 0);
        for goes in members.into_iter().chain(projects) {
            if failed > 0 && self.is_projects(&goes.at) {
                break;
            }
            let went = said::goes(
                &self.label(&goes.at),
                &goes.at.0,
                judged.checkout(goes).named(),
            );
            let let_go = nested.get(&goes.at.0).map_or(&[][..], Vec::as_slice);
            match self.take_checkout(judged, goes, let_go, done)? {
                Ok(()) => done.gone.extend(went),
                Err(e) => {
                    failed += 1;
                    moved += usize::from(e.why() == Some(&crate::vcs::Why::Moved));
                    let why = not_removed(self.label(&goes.at), &e);
                    eprintln!("rwv workweave delete: error: {why}");
                }
            }
        }
        if failed == 0 {
            return self.end_what_was_cut_short(done);
        }
        let resume = match self.deleter {
            Deleter::RetiringOp(_) => {
                crate::op_state::resume_command(crate::op_state::OpVerb::Land)
            }
            Deleter::Operator | Deleter::Landing => self.again(&[]),
        };
        let total = all.len();
        let said = format!(
            "workweave delete completed with {failed} failure(s) out of {total} repo(s); the \
             workweave directory and its record are kept, with every checkout whose removal \
             failed; `{resume}` judges what is left as it stands and goes on"
        );
        Err(match moved == failed {
            true => crate::refusal::refusal(RefusalKind::ChangedSinceJudged, said),
            false => crate::untokened!(Tally, "{said}"),
        })
    }

    /// End each removal a kill cut short once its checkout was gone: nothing
    /// is left there to judge.
    fn end_what_was_cut_short(&self, done: &mut Discarded) -> anyhow::Result<()> {
        let vcs = project_vcs();
        let vcs = vcs.as_ref();
        let listed = load_manifest(self.primary, self.project)?;
        let members = listed.iter_repo_paths().map(|path| path.as_path());
        for place in members.chain([project_rel_dir(self.project)]) {
            let (at, clone) = (self.dir.join(&place), self.primary.join(&place));
            if clone.exists() && cut_short_at(vcs, self.views, &clone, &at)?.is_some() {
                let ended = self
                    .views
                    .recover_linked_letting_go(vcs, &clone, &at, &[])?;
                self.name_what_it_kept(&CheckoutAt(at), ended, done);
            }
        }
        Ok(())
    }

    /// Name what a removal cut short had kept, which it did not come to say.
    fn name_what_it_kept(
        &self,
        at: &CheckoutAt,
        ended: crate::vcs::LinkedRecovered,
        done: &mut Discarded,
    ) {
        let crate::vcs::LinkedRecovered::Finished { kept, held } = ended else {
            return;
        };
        for backup in held.map(|held| *held).into_iter().chain(kept) {
            let holds = vec!["what stood there when a removal was cut short".to_owned()];
            let work = self.kept_edits(at, backup.name.to_string(), holds);
            done.edits.push(work);
        }
    }

    fn take_checkout(
        &self,
        judged: &Judged,
        goes: &CheckoutGoes,
        let_go: &[NestedHolds],
        done: &mut Discarded,
    ) -> anyhow::Result<Result<(), VcsError>> {
        let vcs = project_vcs();
        let (vcs, at) = (vcs.as_ref(), &goes.at.0);
        match judged.stands(goes) {
            Some(Stands::Linked { .. }) => self.take_linked(judged, goes, let_go, done),
            // Either goes with the workweave's folder.
            Some(Stands::CloneInstead { .. } | Stands::LinkedElsewhere { .. }) => {
                Ok(refuse_not_ours_since(vcs, at, let_go))
            }
            Some(Stands::Link { .. }) => {
                crate::symlink::remove(at)
                    .with_context(|| format!("failed to remove the link {}", at.display()))?;
                Ok(self.take_record(judged, goes, done))
            }
            Some(Stands::Missing { .. }) => Ok(self.take_record(judged, goes, done)),
            // Each of these is held whatever is let go.
            Some(Stands::HomeOf { .. } | Stands::StoreGone { .. } | Stands::NoRepository)
            | None => Ok(Err(VcsError::refused(at, crate::vcs::Why::Moved))),
        }
    }

    fn take_linked(
        &self,
        judged: &Judged,
        goes: &CheckoutGoes,
        let_go: &[NestedHolds],
        done: &mut Discarded,
    ) -> anyhow::Result<Result<(), VcsError>> {
        let vcs = project_vcs();
        let (vcs, at) = (vcs.as_ref(), &goes.at.0);
        let store = resolved_worktree_parent(vcs, self.views, at, &self.clone_of(&goes.at));
        let store = store.into_path_buf();
        let (mut edits, mut commits) = (Vec::new(), Vec::new());
        let state = judged.facts.state.of(&goes.at).ok();
        let is_on_a_branch = state.is_some_and(|state| state.on.is_some());
        for kept in judged.checkout(goes).kept() {
            match kept {
                Kept::Persons(Persons::Commit(held, commit))
                    if held.kind == crate::vcs::HeldKind::OfOneCheckout || is_on_a_branch =>
                {
                    let backup = self.keep_commit(vcs, &store, commit)?;
                    let holds = said::kept(at, std::slice::from_ref(kept));
                    let work = self.kept_commit(&goes.at, backup, holds, commit);
                    done.detached_commits.push(work);
                }
                Kept::Persons(Persons::Commit(_, commit)) => {
                    commits.push((kept.clone(), commit.clone()));
                }
                _ => edits.push(kept.clone()),
            }
        }
        let is_projects = self.is_projects(&goes.at);
        let member = RepoPath::below(self.dir, at).ok();
        let listed = load_manifest(self.primary, self.project)?;
        let is_listed = is_projects || member.as_ref().is_some_and(|m| listed.contains_repo(m));
        let step = match self.deleter {
            Deleter::RetiringOp(_) => {
                let repo = match is_projects {
                    true => Some(crate::manifest::RepoKey::Project),
                    false => member.map(crate::manifest::RepoKey::Member),
                };
                let step = repo.map(|repo| removal_step(self.dir, repo, &store, at));
                step.transpose()?.flatten()
            }
            Deleter::Operator | Deleter::Landing => None,
        };
        let ended = self
            .views
            .recover_linked_letting_go(vcs, &store, at, let_go)?;
        if at.exists() && is_listed {
            require_saved(vcs, self.views, at, step.as_ref())?;
        }
        let is_generated = |kept: &Kept| kept.mark() == Some(RestorePointMark::Generated);
        let mark = (commits.is_empty() && !edits.is_empty() && edits.iter().all(is_generated))
            .then_some(RestorePointMark::Generated);
        let removed = remove_checkout(vcs, self.views, &store, at, let_go, mark, step.as_ref());
        let kept = match removed {
            Ok(kept) => kept,
            Err(e) => return Ok(Err(e)),
        };
        self.name_what_it_kept(&goes.at, ended, done);
        if let Some(step) = &step {
            crate::op_state::linked_done(self.dir, step, kept.as_slice())?;
        }
        if let Some(backup) = kept {
            if !edits.is_empty() {
                let holds = said::kept(at, &edits);
                done.edits
                    .push(self.kept_edits(&goes.at, backup.clone(), holds));
            }
            for (held, commit) in &commits {
                let holds = said::kept(at, std::slice::from_ref(held));
                let work = self.kept_commit(&goes.at, backup.clone(), holds, commit);
                done.detached_commits.push(work);
            }
        }
        Ok(Ok(()))
    }

    fn keep_commit(
        &self,
        vcs: &dyn Vcs,
        store: &Path,
        commit: &CommitId,
    ) -> Result<String, VcsError> {
        let source = crate::vcs::BackupSource::DetachedHead;
        let kept = self
            .views
            .store_write(vcs, store, |store, _| store.keep(&source, commit, None))?;
        Ok(kept.backup().name.to_string())
    }

    fn kept_edits(&self, at: &CheckoutAt, backup: String, holds: Vec<String>) -> KeptWork {
        let path = self.label(at);
        let args = format!(
            "restore-point restore {path} {backup} --project {}",
            self.project
        );
        KeptWork {
            back: crate::workspace::rwv_line(self.primary, &args),
            path,
            backup,
            holds,
        }
    }

    /// On a branch, which moves no checkout.
    fn kept_commit(
        &self,
        at: &CheckoutAt,
        backup: String,
        holds: Vec<String>,
        commit: &CommitId,
    ) -> KeptWork {
        let branch = crate::vcs::Action::CreateBranch {
            name: "<name>",
            at: "<commit>",
        };
        let vcs = project_vcs();
        let back = crate::vcs::spelled_in(vcs.as_ref(), branch, &self.clone_of(at));
        KeptWork {
            path: self.label(at),
            backup,
            holds,
            back: back.replace("<commit>", commit.as_str()),
        }
    }

    /// Keep what only the clone's record of a missing folder holds, and drop the
    /// record. A removal of rwv's own that a kill cut short had kept it.
    fn take_record(
        &self,
        judged: &Judged,
        goes: &CheckoutGoes,
        done: &mut Discarded,
    ) -> Result<(), VcsError> {
        let vcs = project_vcs();
        let (vcs, at, clone) = (vcs.as_ref(), &goes.at.0, self.clone_of(&goes.at));
        if cut_short_at(vcs, self.views, &clone, at)?.is_some() {
            let ended = self.views.recover_linked_letting_go(vcs, &clone, at, &[])?;
            self.name_what_it_kept(&goes.at, ended, done);
        } else if let Ok(record) = judged.facts.gone_record.of(&goes.at) {
            let mut kept_with_files = None;
            if !record.staged.is_empty() {
                let view = self.views.store(vcs, &clone)?;
                let stood_at = view.registration(at).and_then(|record| record.at.clone());
                let kept = self
                    .views
                    .linked(vcs, &clone, |linked| linked.keep_of_gone(at))?;
                let kept = kept.ok_or_else(|| VcsError::refused(at, crate::vcs::Why::Moved))?;
                let (name, holds) = (kept.name.to_string(), vec![said::staged(record)]);
                kept_with_files = stood_at.map(|commit| (commit, name.clone()));
                done.edits.push(self.kept_edits(&goes.at, name, holds));
            }
            let own = record
                .own_refs
                .iter()
                .map(|(name, commit)| (name.clone(), commit));
            let commits = record
                .commits
                .iter()
                .map(|commit| (commit.short().to_owned(), commit));
            for (name, commit) in commits.chain(own) {
                let backup = match &kept_with_files {
                    Some((with, backup)) if with == commit => backup.clone(),
                    _ => self.keep_commit(vcs, &clone, commit)?,
                };
                let work = self.kept_commit(&goes.at, backup, vec![name], commit);
                done.detached_commits.push(work);
            }
        }
        prune_registrations_under(vcs, self.views, &clone, at)
    }

    /// Move everything out of the workweave's folder and delete it, but for what
    /// tells a rerun what the folder was.
    fn empty_the_root(&self, judged: &Judged, done: &mut Discarded) -> anyhow::Result<()> {
        let (mut declared, mut undeclared) = (Vec::new(), Vec::new());
        for (name, verdict) in judged.entries() {
            for noted in verdict.named() {
                match noted {
                    Noted::EntryGoes(at) => declared.push(at.name.clone()),
                    Noted::EntryGoesForGood(at) => undeclared.push(at.name.clone()),
                    _ => {}
                }
            }
            done.gone
                .extend(said::goes(name, self.dir, verdict.named()));
        }
        if !declared.is_empty() {
            done.gone.push(format!(
                "{} declared to go with the workweave went: {}",
                entry_count(declared.len()),
                listed_entries(&declared)
            ));
        }
        if !undeclared.is_empty() {
            eprintln!(
                "rwv: discarding {} of {} that nothing declares disposable, with no backup: {}",
                entry_count(undeclared.len()),
                self.dir.display(),
                listed_entries(&undeclared)
            );
        }
        step_out_of(self.dir);
        crate::trash::move_entries_out(
            self.dir,
            &[crate::workspace::WORKWEAVE_MARKER_FILE, DELETING_FILE],
        )?;
        Ok(())
    }

    /// End what names a workweave that is gone. The registry's entry is best
    /// effort: a stale one is pruned by `rwv doctor --fix`, and the delete is
    /// done.
    fn forget(&self) -> anyhow::Result<()> {
        if matches!(self.deleter, Deleter::Operator) {
            crate::test_pause::point("workweave-delete-folder-removed");
            crate::landing_claim::LandingClaim::release_owned_by(
                project_vcs().as_ref(),
                self.views,
                &project_dir(self.primary, self.project),
                self.dir,
            )?;
            crate::test_pause::point("workweave-delete-claim-released");
        }
        if let Err(e) = workweave_index::forget_workweave(self.primary, self.project, self.name) {
            eprintln!(
                "rwv workweave delete: warning: workweave directory removed but registry entry for \
                 `{}` could not be updated ({e:#}); run `rwv doctor --fix` to prune the stale entry",
                self.name
            );
        }
        Ok(())
    }
}

/// End the leases of an operation whose record goes with its workweave.
fn release_leases_of(record: &crate::op_state::OwnerRecord, owner: &Path) {
    let target = record
        .target
        .iter()
        .map(|target| target.as_path().to_path_buf());
    let in_place = record
        .take_in
        .iter()
        .flat_map(crate::op_state::TakeInRecord::in_place_workspaces);
    for leased in target.chain(in_place) {
        crate::op_state::clear_lease_owned_by(&leased, owner);
    }
}

/// Leave `dir` where this process stands in it: on Windows a working directory
/// is an open handle, and `land --retire` runs inside the workweave. One that
/// cannot be read cannot be told to be outside, and leaving it is harmless.
/// The live directory counts, not where the command was typed: `-C` points that
/// elsewhere while the handle stays.
fn step_out_of(dir: &Path) {
    let here = std::env::current_dir().and_then(|d| CanonicalPath::existing(&d));
    let is_inside = match (here, CanonicalPath::existing(dir)) {
        (Ok(here), Ok(dir)) => dir.contains(&here),
        _ => true,
    };
    if let Some(parent) = dir.parent().filter(|_| is_inside) {
        let _ = std::env::set_current_dir(parent);
    }
}

/// Whether `is` holds of `hold`, or of anything in the repository it tells of.
fn any_inside(hold: &Hold, is: &dyn Fn(&Hold) -> bool) -> bool {
    match hold {
        Hold::Inside(_, by) => by.iter().any(|hold| any_inside(hold, is)),
        hold => is(hold),
    }
}

/// Judge into `report` what stops the retire of a workweave before the landing:
/// a person's edits in a member, a lock, a missing folder. What else would hold
/// it is named, for the landing goes on and leaves the workweave.
pub(crate) fn judge_before_landing(
    removing: &Removing,
    refused_already: &[&str],
    report: &mut Report,
) -> anyhow::Result<Vec<String>> {
    let vcs = project_vcs();
    let roots = removing.roots();
    let asked = removing.asked(vcs.as_ref(), &roots, None);
    let plan = Removal::planned(removing.views, &asked)?;
    let facts = plan.facts(removing.views, &asked);
    let words = plan.words(&removing.discards.said(), &facts);
    let judged = Judged::of(plan, facts, words);
    let mut refused = Refused::default();
    let mut has_edits = false;
    let held_entries = judged.entries().filter(|(_, verdict)| verdict.holds());
    let mut will_hold: Vec<String> = held_entries.map(|(name, _)| name.to_owned()).collect();
    for goes in &judged.plan.checkouts {
        let Some((by, unknown)) = judged.checkout(goes).held() else {
            continue;
        };
        let label = removing.label(&goes.at);
        let is_members = !removing.is_projects(&goes.at);
        let is_refused = |hold: &&Hold| match hold {
            Hold::Edit { .. } | Hold::Unsettled(_) | Hold::Region(_) | Hold::Pin(_) => is_members,
            Hold::Locked { .. } | Hold::FolderMissing(_) => true,
            _ => false,
        };
        let is_judged = refused_already.contains(&label.as_str())
            || report.lines().iter().any(|line| line.repo() == label);
        let refusing: Vec<Hold> = by.iter().filter(is_refused).cloned().collect();
        if !refusing.is_empty() && !is_judged {
            has_edits |= refusing
                .iter()
                .any(|hold| matches!(hold, Hold::Edit { .. }));
            removing.say_held(&mut refused, &judged, goes, &refusing, &[])?;
        } else if refusing.len() < by.len() || !unknown.is_empty() {
            will_hold.push(label);
        }
    }
    let found = refused.into_report()?;
    for line in found.lines() {
        report.add(line.clone());
    }
    for note in found.notes() {
        report.note(note);
    }
    if has_edits {
        report.note(format!(
            "--retire: {}, then run the landing again",
            crate::sync::RETIRE_DIRTY_WAY_OUT
        ));
    }
    Ok(will_hold)
}
