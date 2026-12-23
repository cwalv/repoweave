//! The merges git makes and jj does not: a file whose attributes name a merge
//! driver or none, binary content, and a file renamed on one side. gix, which
//! jj-lib already carries, makes them in-process.

use super::index::Stages;
use crate::jj::{oid, OrFailed};
use crate::vcs::{CommitId, VcsError};
use gix::index::entry::Mode;
use gix::merge::blob::builtin_driver::text::Labels;
use gix::merge::blob::platform::{builtin_merge::Pick, DriverChoice, ResourceRef};
use gix::merge::blob::{BuiltinDriver, Platform, Resolution, ResourceKind};
use gix::merge::plumbing::tree::{Options, TreatAsUnresolved};

const WHAT: &str = "merge as git does";

type Entry = (Mode, gix::ObjectId);

/// The file git leaves where it stops, and what it calls the conflict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::jj) struct Left {
    pub(in crate::jj) file: Entry,
    pub(in crate::jj) kind: &'static str,
}

pub(in crate::jj) enum Merged {
    Clean(Entry),
    Stopped(Left),
}

pub(in crate::jj) struct Merger<'r> {
    git: &'r gix::Repository,
    platform: Platform,
    options: Options,
    /// What a driver said, or how it failed.
    pub(in crate::jj) said: String,
}

/// The attributes the tree of `commit` declares.
pub(in crate::jj) fn attributes_of<'r>(
    git: &'r gix::Repository,
    commit: &CommitId,
) -> Result<gix::AttributeStack<'r>, VcsError> {
    let tree = git
        .find_commit(oid(commit))
        .or_failed("read a commit")?
        .tree_id()
        .or_failed("read a commit")?;
    let state = git.index_from_tree(&tree).or_failed("read a tree")?;
    git.attributes_only(
        &state,
        gix::worktree::stack::state::attributes::Source::IdMapping,
    )
    .or_failed("read attributes")
}

pub(in crate::jj) fn is_regular(mode: Mode) -> bool {
    mode == Mode::FILE || mode == Mode::FILE_EXECUTABLE
}

pub(in crate::jj) fn is_binary(text: &[u8]) -> bool {
    text.iter().take(8000).any(|b| *b == 0)
}

impl<'r> Merger<'r> {
    /// `declared_in`: the commit whose attributes choose the drivers.
    pub(in crate::jj) fn new(
        git: &'r gix::Repository,
        declared_in: &CommitId,
    ) -> Result<Self, VcsError> {
        let mut platform = git
            .merge_resource_cache(Default::default())
            .or_failed(WHAT)?;
        platform.attr_stack = attributes_of(git, declared_in)?.detach();
        Ok(Self {
            git,
            platform,
            options: git.tree_merge_options().or_failed(WHAT)?.into(),
            said: String::new(),
        })
    }

    /// The merge of a file both sides changed; `None` where git merges it line
    /// by line, or there are no three texts to merge.
    pub(in crate::jj) fn file(
        &mut self,
        path: &str,
        [base, ours, theirs]: Stages,
    ) -> Result<Option<Merged>, VcsError> {
        let (Some(ours), Some(theirs)) = (ours, theirs) else {
            return Ok(None);
        };
        let base = base.filter(|(mode, _)| is_regular(*mode));
        let base_id = base.map(|(_, id)| id);
        if !is_regular(ours.0)
            || !is_regular(theirs.0)
            || ours.1 == theirs.1
            || [ours.1, theirs.1].map(Some).contains(&base_id)
        {
            return Ok(None);
        }
        let absent = (Mode::FILE, gix::ObjectId::null(self.git.object_hash()));
        for (kind, (mode, id)) in [
            (ResourceKind::CommonAncestorOrBase, base.unwrap_or(absent)),
            (ResourceKind::CurrentOrOurs, ours),
            (ResourceKind::OtherOrTheirs, theirs),
        ] {
            let mode = match mode == Mode::FILE_EXECUTABLE {
                true => gix::objs::tree::EntryKind::BlobExecutable,
                false => gix::objs::tree::EntryKind::Blob,
            };
            self.platform
                .set_resource(id, mode, path.into(), kind, &self.git.objects)
                .or_failed(WHAT)?;
        }
        let set = self
            .platform
            .prepare_merge(&self.git.objects, self.options.blob_merge)
            .or_failed(WHAT)?;
        let plain = |side: ResourceRef<'_>| side.data.as_slice().is_some_and(|t| !is_binary(t));
        if set.driver == DriverChoice::BuiltIn(BuiltinDriver::Text)
            && [set.ancestor, set.current, set.other]
                .into_iter()
                .all(plain)
        {
            return Ok(None);
        }
        let mut text = Vec::new();
        let (made, clean, kind) = match set.configured_driver() {
            Err(builtin) => {
                let mut input = gix::diff::blob::InternedInput::default();
                let (pick, resolution) =
                    set.builtin_merge(builtin, &mut text, &mut input, Labels::default());
                let clean = resolution != Resolution::Conflict;
                match pick {
                    Pick::Buffer => (Some(text), clean, "contents"),
                    Pick::Ancestor | Pick::Ours | Pick::Theirs => (None, clean, "binary"),
                }
            }
            Ok(driver) => {
                let command = driver.command.clone();
                let context = self.options.blob_merge_command_ctx.clone();
                let mut run = set
                    .prepare_external_driver(command, Labels::default(), context)
                    .or_failed(WHAT)?;
                if let Some(top) = self.git.workdir() {
                    run.current_dir(top);
                }
                run.stdout(std::process::Stdio::piped());
                run.stderr(std::process::Stdio::piped());
                let ended = run.output();
                let code = ended.as_ref().ok().and_then(|out| out.status.code());
                if let Ok(out) = &ended {
                    self.said.push_str(&String::from_utf8_lossy(&out.stdout));
                    self.said.push_str(&String::from_utf8_lossy(&out.stderr));
                }
                if code != Some(0) {
                    let how = match &ended {
                        Ok(out) => out.status.to_string(),
                        Err(e) => e.to_string(),
                    };
                    let said = format!("{path}: merge driver {} failed: {how}\n", driver.name);
                    self.said.push_str(&said);
                }
                // git takes what a driver wrote up to the exit status a shell
                // gives one a signal ended.
                let made = match code {
                    Some(0..=128) => {
                        let mut written = run.open_result_file().or_failed(WHAT)?;
                        std::io::Read::read_to_end(&mut written, &mut text).or_failed(WHAT)?;
                        Some(text)
                    }
                    _ => None,
                };
                (made, code == Some(0), "contents")
            }
        };
        let id = match made {
            Some(text) => self.git.write_blob(text).or_failed(WHAT)?.detach(),
            None => ours.1,
        };
        let base_mode = base.map(|(mode, _)| mode);
        let (mode, modes_agree) = match ours.0 == theirs.0 || base_mode == Some(ours.0) {
            true => (theirs.0, true),
            false => (ours.0, base_mode == Some(theirs.0)),
        };
        let file = (mode, id);
        Ok(Some(match clean && modes_agree {
            true => Merged::Clean(file),
            false => Merged::Stopped(Left { file, kind }),
        }))
    }

    /// The tree of `theirs` merged into `ours` from `base`; `None` where git
    /// would stop too.
    pub(in crate::jj) fn trees(
        &mut self,
        base: gix::ObjectId,
        ours: gix::ObjectId,
        theirs: gix::ObjectId,
    ) -> Result<Option<gix::ObjectId>, VcsError> {
        use gix::objs::Write as _;
        let git = self.git;
        let mut diffs = git.diff_resource_cache_for_tree_diff().or_failed(WHAT)?;
        let mut merged = gix::merge::plumbing::tree(
            &base,
            &ours,
            &theirs,
            Labels::default(),
            git,
            |text| git.write_buf(gix::objs::Kind::Blob, text),
            &mut Default::default(),
            &mut diffs,
            &mut self.platform,
            self.options.clone(),
        )
        .or_failed(WHAT)?;
        if merged.has_unresolved_conflicts(TreatAsUnresolved::git()) {
            return Ok(None);
        }
        merged
            .tree
            .write(|tree| git.write(tree))
            .map(Some)
            .or_failed(WHAT)
    }
}
