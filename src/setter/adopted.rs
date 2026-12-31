//! A repository that stands becomes a project, in one plan over its checkout.

use super::checkout::{InEach, ProjectAt, Turn};
use super::lock::Written;
use super::{as_text, Look, Projects, Step, Turning};
use crate::manifest::{History, LockFile, Manifest};
use crate::plan::snapshot::Snapshot;
use crate::plan::{Bytes, Commit, Draft, HeadAt};
use crate::refusal::RefusalKind;
use crate::whose::change::ConfigAt;
use crate::workspace::WorkspaceContext;
use anyhow::Context;
use std::rc::Rc;

/// Make the repository of `ctx`'s project, which has no `rwv.toml`, a project with
/// this `history`. What a person has not committed stays so.
pub(crate) fn adopts(
    ctx: &WorkspaceContext,
    typed: (&str, &[&str]),
    history: History,
) -> anyhow::Result<()> {
    let projects = Projects::of(&[ctx], crate::git::kept_texts())?;
    let look = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
        let at = projects.last().open(asking, Rc::default(), true)?;
        at.becomes_a_project(asking, draft, history)
    };
    let look = projects.writes_what(typed, None, &look)?.came;
    projects.tell(vec![look]);
    Ok(())
}

impl ProjectAt<'_> {
    fn becomes_a_project(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        history: History,
    ) -> anyhow::Result<Look<'static>> {
        let from = self.texts(asking, Manifest::FILE_NAME)?;
        if from.file.is_some() {
            crate::refuse!(
                RefusalKind::InapplicableFlag,
                "`--adopt-project-repo` writes the rwv.toml a repository lacks, and {} has one: \
                 it is the project already",
                self.at
            );
        }
        let (text, manifest) = crate::init::skeleton(history)?;
        let toml = self.goes_whole(Manifest::FILE_NAME, from, text.into_bytes())?;
        let (lock, written) = self.first_lock(asking)?;
        let both = [&manifest; 2];
        let mut beside = self.beside(asking, draft, &manifest, both, &Step::Alone, written)?;
        beside.root_shows_another = false;
        let mut turns = vec![toml, lock];
        turns.extend(self.has_the_lock_driver(asking, draft)?);
        beside.authored.turns.splice(0..0, turns);
        if let HeadAt::Branch(on) = &self.head {
            let at = (&*self.at.0, &self.store);
            let (vcs, views) = (self.vcs, &*self.views);
            crate::branch::leads_trunk(asking, draft, (vcs, views), self.project, at, &on.branch)?;
        }
        let turning = Turning {
            beside,
            message: format!("init {} --adopt-project-repo", self.project),
            notes: Vec::new(),
            file: manifest,
            carries_more: false,
        };
        let says = format!(
            "Made the repository at {} project '{}'",
            self.at, self.project
        );
        self.turned(draft, turning, says, false)
    }

    /// The lock of a project without members, over whatever one stands there.
    fn first_lock(&self, asking: &Snapshot<'_>) -> anyhow::Result<(Turn, Option<Written>)> {
        let from = self.texts(asking, LockFile::FILE_NAME)?;
        let read = |text: &Option<Vec<u8>>| {
            let text = as_text(text.as_deref()?).ok()?;
            LockFile::from_json_str(text).ok()
        };
        let then = LockFile {
            repositories: Default::default(),
        };
        let text = crate::lock::render(&then)?.into_bytes();
        let written = (from.file.as_ref() != Some(&text)).then(|| Written {
            text: text.clone(),
            then,
            was: read(&from.file),
            committed: read(&from.committed),
        });
        Ok((self.goes_whole(LockFile::FILE_NAME, from, text)?, written))
    }

    /// Have the lock's merge driver defined in the store, and declared in each text
    /// of the file that declares it.
    fn has_the_lock_driver(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
    ) -> anyhow::Result<Option<Turn>> {
        let store = self.vcs.project_store();
        let driver = store.and_then(|store| store.merge_driver());
        let alone = driver.and_then(|driver| Some((driver, driver.declared_in(None)?)));
        let Some((driver, alone)) = alone else {
            return Ok(None);
        };
        for (key, value) in driver.definition() {
            let (store, key) = (self.store.clone(), key.to_owned());
            let value = value.map(|value| Bytes(value.as_bytes().to_vec()));
            draft.sets(ConfigAt { store, key }, value.into_iter().collect());
        }
        let path = crate::path_spelling::weave_relative(&alone.file);
        let from = self.texts(asking, &path)?;
        let declared = |text: &Option<Vec<u8>>| {
            let held = text.as_deref().map(as_text).transpose();
            let new = driver.declared_in(held.with_context(|| path.clone())?);
            let new = new.map(|declared| declared.text.into_bytes());
            anyhow::Ok(new.or_else(|| text.clone()))
        };
        let to = InEach {
            committed: declared(&from.committed)?,
            staged: match (&from.committed, &from.staged) {
                (Some(_), None) => None,
                (_, staged) => declared(staged)?,
            },
            file: declared(&from.file)?,
        };
        Ok(Some(Turn::new(path, from, to)))
    }
}
