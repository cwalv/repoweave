//! Taking a whole workweave away. Everything that stands in it is judged, and one
//! plan has it go, or says what holds it and changes nothing.

use super::*;
use crate::diagnosis::{Report, State};
use crate::gone_record::Records;
use crate::records::BranchName;
use crate::whose::change::{CheckoutAt, RootAt};
use crate::whose::facts::Stands;
use crate::whose::removal::{Answered, Asked, CheckoutGoes, Judged, Removal, Said};
use crate::whose::{said, Hold};
use std::collections::BTreeSet;

mod planned;

pub(crate) use planned::take_away;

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

/// The landing that takes a workweave away once it's through.
#[derive(Clone, Copy)]
pub(crate) enum Landing<'a> {
    /// A person deletes it.
    None,
    NotBegun,
    /// Into this branch, by which its branches are judged.
    Done(&'a BranchName),
}

/// A workweave on its way out. Its place on disk is known: whoever comes by a name
/// asks the registry first ([`delete_workweave`]), and a landing has round-tripped
/// the marker.
pub(crate) struct Goes<'a> {
    pub(crate) views: &'a crate::views::Views,
    pub(crate) primary: &'a Path,
    pub(crate) project: &'a ProjectName,
    pub(crate) name: &'a WorkweaveName,
    pub(crate) dir: &'a Path,
    pub(crate) discards: Discards,
    pub(crate) remote_deletes: &'a crate::deletion::RemoteDeletes,
    pub(crate) landing: Landing<'a>,
    /// The entry of the run that this is the rest of.
    pub(crate) goes_on_from: Option<&'a str>,
}

/// What became of a workweave that was to go.
pub(crate) enum End {
    Gone(WorkweaveDeletion),
    /// Something holds it, and nothing was written.
    Left(anyhow::Error),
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

impl Goes<'_> {
    /// The line that does it again with `adding`. It repeats every flag this
    /// run was given, since one dropped brings back the refusal it waived.
    fn again(&self, adding: &[&'static str]) -> String {
        let mut flags = self.discards.given();
        flags.extend(
            adding
                .iter()
                .filter(|flag| !self.discards.given().contains(flag)),
        );
        let flags = crate::diagnosis::flags_after(&flags);
        match self.landing {
            Landing::None | Landing::Done(_) => {
                delete_line(self.primary, self.project, self.name, &flags)
            }
            // A landing not begun takes no word.
            Landing::NotBegun => crate::workspace::rwv_line(self.dir, "land --retire"),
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
        answered: Option<&'b Answered>,
    ) -> Asked<'b> {
        Asked {
            vcs,
            primary: &roots.0,
            project: self.project,
            workweave: Some(&roots.1),
            feature,
            remote_deletes: self.remote_deletes,
            goes_as_fetched: self.discards.unpublished.is_some(),
            answered: answered.filter(|_| self.discards.unpublished.is_none()),
        }
    }

    fn roots(&self) -> (RootAt, RootAt) {
        (RootAt(self.primary.into()), RootAt(self.dir.into()))
    }

    fn of_this_verb(&self, judging: crate::diagnosis::Judging) -> crate::diagnosis::Judging {
        match self.landing {
            Landing::None | Landing::Done(_) => judging
                .by_verb("workweave delete")
                .given(&self.discards.given())
                .bind("<ww>", self.name)
                .bind("<project>", self.project),
            Landing::NotBegun => judging,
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
            Some(Stands::LinkedElsewhere { store }) => refused.say(
                RefusalKind::StandaloneInWorkweave,
                self.another_there(&goes.at, &format!("a checkout of another clone, {store},")),
            ),
            Some(Stands::Link { to }) => refused.say(
                RefusalKind::StandaloneInWorkweave,
                self.another_there(&goes.at, &format!("a link to {}", to.display())),
            ),
            Some(Stands::Missing { .. }) => {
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
                let linked = linked_to(project_vcs().as_ref(), self.views, dir);
                let linked = links_again(&linked.unwrap_or_default());
                refused.say(
                    RefusalKind::StandaloneInWorkweave,
                    self.another_there(&goes.at, "a clone of its own") + &linked,
                );
            }
            None => {}
        }
        Ok(())
    }

    /// Once it is moved out the checkout's folder is missing, so the line that ends
    /// this then lets go of what the clone still has of that.
    fn another_there(&self, at: &CheckoutAt, what: &str) -> String {
        format!(
            "{}: {what} stands in the checkout's place, and no word lets it go with the \
             workweave. Move {} out of the workweave; then `{}` ends this, and keeps what the \
             member's clone still has of the checkout",
            self.label(at),
            at.0.display(),
            self.again(&[UNCOMMITTED])
        )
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
            let meant = match self.landing {
                Landing::None | Landing::Done(_) => format!(
                    ". Or say that it is meant to be gone, and have that kept in a restore point: \
                     `{}`",
                    self.again(&[UNCOMMITTED])
                ),
                Landing::NotBegun => format!(", then `{again}`"),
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
        let vcs = project_vcs();
        let records = Records::of(vcs.as_ref(), self.views, self.primary, self.project);
        refused.say(
            RefusalKind::DroppedRepoHasUniqueCommits,
            format!(
                "{label}: its folder is gone, and only its clone's record of it holds:\n  {holds}\n\
                 {}. Then `{again}`",
                records.goes_on(clone, dir, by)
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
                } => hidden.push(at.path.to_lossy()),
                Hold::Edit { at, .. } | Hold::Unsettled(at) => {
                    edits.insert(at.path.to_lossy());
                }
                Hold::Region(at) | Hold::Pin(at) => drop(edits.insert(at.file.path.to_lossy())),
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
            if is_moved && !matches!(self.landing, Landing::NotBegun) {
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
        let holds = said::insides(&judged.facts, self.dir, base, by).join("\n  ");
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
                inside.extend(said::insides(&judged.facts, self.dir, self.dir, &found));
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
            .map(|name| self.dir.join(crate::path_spelling::native_relative(name)))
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
    goes: &Goes,
    refused_already: &[&str],
    report: &mut Report,
) -> anyhow::Result<Vec<String>> {
    let vcs = project_vcs();
    let roots = goes.roots();
    let asked = goes.asked(vcs.as_ref(), &roots, None, None);
    let plan = Removal::planned(goes.views, &asked)?;
    let facts = plan.facts(goes.views, &asked);
    let words = plan.words(&goes.discards.said(), &facts);
    let judged = Judged::of(plan, facts, words);
    let mut refused = Refused::default();
    let mut has_edits = false;
    let held_entries = judged.entries().filter(|(_, verdict)| verdict.holds());
    let mut will_hold: Vec<String> = held_entries.map(|(name, _)| name.to_owned()).collect();
    for checkout in &judged.plan.checkouts {
        let Some((by, unknown)) = judged.checkout(checkout).held() else {
            continue;
        };
        let label = goes.label(&checkout.at);
        let is_members = !goes.is_projects(&checkout.at);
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
            goes.say_held(&mut refused, &judged, checkout, &refusing, &[])?;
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
