//! The integrations' tools that a change has run once its files stand, and what
//! of theirs the commit then takes in.

use super::authored::Authored;
use super::checkout::{ProjectAt, Site, Turn};
use super::Edit;
use crate::activate::LinksToBe;
use crate::integration::{Install, InstallRun, Integration, IssueMessage, MissingTool};
use crate::manifest::LockFile;
use crate::owned_state::{
    generation_inputs_to_be, moved_inputs, owned_digest, Generation, LedgerEntry,
};
use crate::path_spelling::{native_relative, shell_word};
use crate::plan::afterwards::Tool;
use crate::plan::snapshot::Snapshot;
use crate::plan::{Bytes, Commit, Content, Draft};
use crate::skipped::{SkipReason, SkippedEffect};
use crate::tool_program::ToolProgram;
use crate::tree_path::TreePath;
use crate::whose::facts::Digest;
use crate::whose::parts::ProjectFiles;
use crate::whose::{tools, Kept, Persons};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

/// What a plan is made for.
pub(crate) enum Step<'a> {
    /// The whole change, for a verb that has no tool run.
    Alone,
    /// The files alone where a tool is to run then, and else the whole change.
    BeforeTools(&'a Tools<'a>),
    /// The commit, once the tools have run, of the same change.
    AfterTools(&'a [Ran], &'a Edit<'a>),
    /// What a tool wrote noted as such, where there was to be no commit, so that
    /// nobody takes it for a person's.
    NotCommitted(&'a [Ran], &'a Edit<'a>),
}

impl<'a> Step<'a> {
    pub(crate) fn after_tools(&self) -> Option<(&'a [Ran], &'a Edit<'a>)> {
        match *self {
            Self::Alone | Self::BeforeTools(_) => None,
            Self::AfterTools(ran, edit) | Self::NotCommitted(ran, edit) => Some((ran, edit)),
        }
    }
}

/// How a verb has the integrations' tools run.
pub(crate) struct Tools<'a> {
    /// Why it has none run.
    pub(crate) not_run: Option<SkipReason>,
    /// The verb as a person types it to have all of it done again.
    pub(crate) again: &'a str,
    /// Why the release on `PATH` can't be used, of each that was asked.
    releases: RefCell<BTreeMap<String, Option<IssueMessage>>>,
}

impl<'a> Tools<'a> {
    pub(crate) fn new(not_run: Option<SkipReason>, again: &'a str) -> Self {
        Self {
            not_run,
            again,
            releases: RefCell::default(),
        }
    }

    /// Asked once: a look that is taken anew starts no program again.
    fn release_refused(&self, integration: &dyn Integration) -> Option<IssueMessage> {
        let mut releases = self.releases.borrow_mut();
        let answer = releases.entry(integration.name().to_owned());
        let ask = || integration.require_tool_release().err();
        let answer = answer.or_insert_with(|| ask().map(|why| IssueMessage::of_error(&why)));
        answer.clone()
    }
}

/// A tool that runs once the files stand, and what stood there as it began.
pub(crate) struct ToRun {
    pub(crate) integration: String,
    pub(crate) tool: Tool,
    pub(super) run: InstallRun,
    name: crate::integration::Tool,
    pub(super) inputs: BTreeMap<String, String>,
    /// Somebody changed the lock before.
    pub(super) was_changed: bool,
    /// The lock as it stands in the project before the plan.
    pub(super) stood: Option<Vec<u8>>,
    /// The root shows the lock by a link of rwv's.
    is_linked: bool,
}

impl ToRun {
    /// `text` as the tool made it of `inputs`.
    pub(super) fn made(&self, text: &[u8], inputs: BTreeMap<String, String>) -> Generation {
        let digest = owned_digest(text);
        Generation {
            entry: LedgerEntry::Generated { digest, inputs },
            is_noted_anew: self.run.notes_inputs,
        }
    }
}

/// A tool that ran, and how it ended.
pub(crate) struct Ran {
    pub(crate) it: ToRun,
    pub(crate) failed: Option<String>,
}

impl Ran {
    pub(crate) fn failure(&self) -> Option<Failed> {
        let how = format!(": {}", self.failed.as_ref()?);
        Some(Failed {
            integration: self.it.integration.clone(),
            why: crate::integrations::failed(self.it.name, &self.it.run, &how).into(),
        })
    }
}

/// An integration whose tool did nothing for the lock, or not all.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Failed {
    pub(crate) integration: String,
    pub(crate) why: IssueMessage,
}

pub(super) type Leaves<'a> = dyn Fn(&str, &InstallRun, &Authored) -> bool + 'a;

enum Asked {
    IsOff,
    Asked(anyhow::Result<Install>),
}

impl Site<'_> {
    /// Plan the tools that `on_disk` asks for, but for each that `leaves` says has
    /// nothing to do, and answer them. Whatever keeps one from running is noted in
    /// `authored`.
    pub(crate) fn runs_tools(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        on_disk: &ProjectFiles<'_>,
        (tools, leaves): (&Tools<'_>, Option<&Leaves<'_>>),
        links: &LinksToBe,
        authored: &mut Authored,
    ) -> anyhow::Result<Vec<ToRun>> {
        if tools.not_run.is_some() {
            return Ok(Vec::new());
        }
        let texts = self.files_then(asking, on_disk, links, authored)?;
        let mut answers = on_disk.asked_where_files_hold(&texts, &|own, ctx| {
            let is_off = !ctx.config().installs() && own.has_install_hook();
            let asked = match is_off {
                true if own.hook_has_work(ctx).unwrap_or(true) => Asked::IsOff,
                true => Asked::Asked(Ok(Install::Nothing)),
                false => Asked::Asked(own.install(ctx)),
            };
            (own.name().to_owned(), asked)
        })?;
        answers.retain(|(integration, asked)| match asked {
            Asked::Asked(Ok(Install::Runs(run))) => {
                leaves.is_none_or(|leaves| !leaves(integration, run, authored))
            }
            _ => true,
        });
        let runs = |(_, asked): &_| matches!(asked, Asked::Asked(Ok(Install::Runs(_))));
        let before = match answers.iter().any(runs) {
            true => asking
                .judged(&|asked| tools::before_tools_asked(asked, self.vcs, on_disk, self.root))?,
            false => tools::BeforeTools::default(),
        };
        let builtin = crate::integrations::builtin_integrations();
        let mut to_run = Vec::new();
        for (integration, asked) in answers {
            let own = builtin.iter().find(|own| own.name() == integration);
            let own = own.expect("it answered").as_ref();
            let fails = |why: IssueMessage| Failed {
                integration: integration.clone(),
                why,
            };
            let run = match asked {
                Asked::IsOff => {
                    let skipped = SkippedEffect::install_disabled(own);
                    authored.skipped.push(skipped);
                    continue;
                }
                Asked::Asked(Ok(Install::Nothing)) => continue,
                Asked::Asked(Ok(Install::Waits(said))) => {
                    authored.told.push(said);
                    continue;
                }
                Asked::Asked(Err(why)) => {
                    authored.failed.push(fails(IssueMessage::of_error(&why)));
                    continue;
                }
                Asked::Asked(Ok(Install::Runs(run))) => run,
            };
            if let Some(why) = before.not_run.get(&integration) {
                let said = format!("{integration}: its tool was not run, for {why}");
                authored.left.push(said);
                continue;
            }
            let Some(missing) = MissingTool::of_one(own) else {
                continue;
            };
            let name = missing.tool();
            if ToolProgram::of(name).is_none() {
                let skipped = SkippedEffect::tool_missing(own, missing);
                authored.skipped.push(skipped);
                continue;
            }
            if let Some(why) = tools.release_refused(own) {
                authored.failed.push(fails(why));
                continue;
            }
            let lock = run.lock.to_owned();
            if let Some(seed) = &run.seed {
                let seed = seed.clone().into_bytes();
                authored.by_tools.insert(lock.clone(), owned_digest(&seed));
                draft.writes(self.file_at(&lock), Some(Content::Text(Bytes(seed))));
            }
            let tool = Tool {
                program: name.name().to_owned(),
                args: run.args.iter().map(|arg| (*arg).to_owned()).collect(),
                dir: self.root.to_path_buf(),
            };
            draft.runs(tool.clone(), tools.again, Vec::new());
            to_run.push(ToRun {
                inputs: self.inputs(on_disk, &lock, authored),
                was_changed: before.changed.contains(&lock),
                stood: self.text_of(asking, &lock),
                is_linked: links.recorded.contains(&lock),
                integration,
                tool,
                run,
                name,
            });
        }
        if !to_run.is_empty() {
            draft.goes_on(tools.again);
        }
        if to_run.iter().any(|it| it.was_changed) {
            let runs = to_run.iter().filter(|it| it.was_changed);
            let runs: BTreeSet<_> = runs.map(|it| TreePath::of_text(it.run.lock)).collect();
            let mut kept = before.kept;
            kept.retain(|kept| match kept {
                Kept::GeneratedFile(at) | Kept::Persons(Persons::Edit(at)) => {
                    runs.contains(&at.path)
                }
                _ => false,
            });
            let what = crate::whose::said::kept(&self.at.0, &kept);
            let name = self.restore_point(draft, &kept)?;
            let said = name.map(|name| self.kept_as(&name, what));
            authored.kept_before_tools = said.filter(|said| !authored.told.contains(said));
        }
        Ok(to_run)
    }

    /// The files of the integrations as they stand once the plan is written.
    fn files_then(
        &self,
        asking: &Snapshot<'_>,
        on_disk: &ProjectFiles<'_>,
        links: &LinksToBe,
        authored: &Authored,
    ) -> anyhow::Result<BTreeMap<String, Option<Vec<u8>>>> {
        let mut texts = BTreeMap::new();
        let files = on_disk.authored().into_keys();
        for path in files.chain(on_disk.by_tools().into_keys()) {
            let text = match authored.then.get(&path) {
                Some(text) => text.clone(),
                None => match asking.content_of(&self.file_at(&path)) {
                    Ok(Some(Content::Text(Bytes(text)))) => Some(text),
                    Ok(None) => None,
                    Ok(Some(Content::Link(_) | Content::Digest(_))) | Err(_) => {
                        std::fs::read(self.at.0.join(native_relative(&path))).ok()
                    }
                },
            };
            texts.insert(path, text);
        }
        // A tool reads the root's, where a file stays in the place of its link.
        for path in on_disk.by_tools().into_keys() {
            let at_root = LinksToBe::place(self.root, &path);
            if links.recorded.contains(&path) {
                continue;
            }
            if let Ok(Some(Content::Text(Bytes(text)))) = asking.content_of(&at_root) {
                texts.insert(path, Some(text));
            }
        }
        Ok(texts)
    }

    /// What the tool that writes `lock` reads, once the files stand as they do in
    /// `authored`.
    pub(super) fn inputs(
        &self,
        on_disk: &ProjectFiles<'_>,
        lock: &str,
        authored: &Authored,
    ) -> BTreeMap<String, String> {
        const CARGO: &str = "Cargo.toml";
        let text = match authored.then.get(CARGO) {
            Some(text) => text.clone(),
            None => std::fs::read(self.root.join(CARGO)).ok(),
        };
        let text = text.and_then(|text| String::from_utf8(text).ok());
        let pins = match &authored.lock {
            Some(lock) => Some(lock.then.clone()),
            None => LockFile::from_state(&LockFile::path_in(&self.at.0)).ok(),
        };
        generation_inputs_to_be(on_disk, lock, text, pins)
    }
}

impl ProjectAt<'_> {
    /// Whether this change gives the tool of `integration` nothing to do: its lock
    /// is in the commit as it stands, and so is all that the tool reads once the
    /// plan is written. It is the commit that is compared, and not the files as they
    /// stand now, for a run cut short before its tool left its files behind.
    pub(super) fn leaves_as_it_is(
        &self,
        [as_committed, on_disk]: [&ProjectFiles<'_>; 2],
        integration: &str,
        run: &InstallRun,
        links: &LinksToBe,
        authored: &Authored,
    ) -> bool {
        let is_edited = |path: &str| self.seen.edits.iter().any(|edit| edit.path == path);
        let is_written = |path: &str| authored.turns.iter().any(|turn| turn.path == path);
        let is_as_committed =
            |path: &str| self.in_tip.contains_key(&TreePath::of_text(path)) && !is_edited(path);
        let mut read = on_disk.read_by_the_tool_of(integration).into_iter();
        run.notes_inputs
            && run.goes_on
            && is_as_committed(run.lock)
            && as_committed.given_for(run.lock) == on_disk.given_for(run.lock)
            && authored.lock.is_none()
            && !is_edited(LockFile::FILE_NAME)
            && !authored.shows_others
            && links.turns.is_empty()
            && links.left.is_empty()
            && read.all(|(path, is_each_weaves)| {
                !is_written(&path) && (is_each_weaves || is_as_committed(&path))
            })
    }

    /// Take in what the tools that `ran` wrote: each lock that nobody had changed
    /// before, and that was made from rwv's part as the commit has it.
    pub(crate) fn takes_locks(
        &self,
        asking: &Snapshot<'_>,
        [in_commit, on_disk]: [&ProjectFiles<'_>; 2],
        ran: &[Ran],
        authored: &mut Authored,
    ) -> anyhow::Result<()> {
        let paths: BTreeSet<String> = ran.iter().map(|ran| ran.it.run.lock.to_owned()).collect();
        let links = self.links_among(&paths)?;
        for Ran { it, failed } in ran {
            let (lock, integration) = (it.run.lock, it.integration.as_str());
            if failed.is_some() || links.contains(lock) || !on_disk.is_on(integration) {
                continue;
            }
            if it.was_changed {
                authored.stay_out.push(lock.to_owned());
                continue;
            }
            let inputs = self.inputs(on_disk, lock, authored);
            let moved = moved_inputs(&it.inputs, &inputs);
            if !moved.is_empty() {
                authored.left.push(format!(
                    "{integration}: {} changed while {} ran, so {lock} stays out of the commit",
                    moved.join(", "),
                    it.name
                ));
                continue;
            }
            let from = self.texts(asking, lock)?;
            let mut to = from.clone();
            if it.is_linked {
                let at_root = asking.content_of(&LinksToBe::place(self.root, lock));
                if let Ok(Some(Content::Text(Bytes(text)))) = at_root {
                    to.file = Some(text);
                    authored.from_root.insert(lock.to_owned());
                }
            }
            let Some(text) = to.file.clone() else {
                continue;
            };
            authored
                .by_tools
                .insert(lock.to_owned(), owned_digest(&text));
            let made = it.made(&text, inputs);
            authored.made.insert(lock.to_owned(), made);
            authored.then.insert(lock.to_owned(), Some(text.clone()));
            let (is_of_the_part, edited) =
                self.is_made_from_the_commits_part([in_commit, on_disk], integration, authored)?;
            let is_shown = from.committed.is_some() || !self.keeps.passes_over(&self.at, lock)?;
            if is_of_the_part && is_shown {
                let text = Some(self.taken_in(lock, &text)?);
                if from.staged == from.committed {
                    to.staged = text.clone();
                }
                to.committed = text;
                if !edited.is_empty() && to.committed != from.committed {
                    authored.told.push(format!(
                        "{lock} goes in as made with your uncommitted edit of {}",
                        edited.join(", ")
                    ));
                }
                authored.go_in.insert(lock.to_owned());
            }
            if to != from {
                authored.turns.push(Turn::new(lock.to_owned(), from, to));
            }
        }
        Ok(())
    }

    /// Whether rwv's part of each file that `integration` has its lock made from
    /// is the same in the file and in the commit to be, and which of those files
    /// differ elsewhere.
    fn is_made_from_the_commits_part(
        &self,
        [in_commit, on_disk]: [&ProjectFiles<'_>; 2],
        integration: &str,
        authored: &Authored,
    ) -> anyhow::Result<(bool, Vec<String>)> {
        let mut edited = Vec::new();
        if !in_commit.is_on(integration) {
            return Ok((false, edited));
        }
        for shared in on_disk.shared_by(integration) {
            let turn = authored.turns.iter().find(|turn| turn.path == shared);
            let [committed, file] = match turn {
                Some(turn) => [turn.to.committed.clone(), turn.to.file.clone()],
                None => {
                    let untouched = self.vcs.untouched();
                    let was = untouched.recorded(&self.at, shared, Some(&self.tip))?;
                    let file = self.at.0.join(native_relative(shared));
                    [was.committed, std::fs::read(file).ok()]
                }
            };
            if !on_disk.is_same_part(shared, committed.as_deref(), file.as_deref())? {
                return Ok((false, edited));
            }
            let digest = |text: Option<Vec<u8>>| text.map(|text| Digest::of(&text));
            if digest(committed) != digest(file) {
                edited.push(shared.to_owned());
            }
        }
        Ok((true, edited))
    }

    /// How a person commits each of the locks that `stay_out`.
    pub(crate) fn tells_to_commit(&self, authored: &mut Authored) {
        for lock in std::mem::take(&mut authored.stay_out) {
            if authored.old_locks.names(&lock) {
                continue;
            }
            let dir = crate::workspace::quoted(&self.at.0);
            let word = shell_word(&lock);
            authored.told.push(format!(
                "{lock} was changed before its tool went on from it, so it is not in the commit; \
                 to commit it as it stands:\n    git -C {dir} add -- {word}\n    git -C {dir} \
                 commit -m {word} -- {word}"
            ));
        }
    }
}
