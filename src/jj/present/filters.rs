//! What git makes of a file between its store and a checkout, by the attributes
//! and settings in force: filter programs, line endings, encodings.

use super::encoding::Utf;
use super::gits_encodings::{not_in_its_encoding, Encoder, Encoding};
use super::index;
use super::modes;
use crate::jj::{failed, file_reads, OrFailed};
use crate::vcs::VcsError;
use futures::StreamExt as _;
use gix::attrs::StateRef;
use gix::bstr::BStr;
use gix::config::Source as ConfigSource;
use gix::filter::plumbing::driver::{self, shutdown};
use gix::filter::plumbing::pipeline::convert::to_worktree;
use gix::filter::plumbing::pipeline::CrlfRoundTripCheck;
use gix::filter::plumbing::{eol, pipeline};
use gix::index::entry::{Flags, Mode, Stage, Stat};
use gix::worktree::stack::state::attributes::Source;
use jj_lib::backend::{MergedTreeValue, TreeValue};
use jj_lib::matchers::EverythingMatcher;
use jj_lib::merged_tree::MergedTree;
use jj_lib::object_id::ObjectId as _;
use jj_lib::repo_path::RepoPathBuf;
use pollster::FutureExt as _;
use std::borrow::Cow;
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;

const ATTRIBUTES: &str = ".gitattributes";

const CONVERTING: [&str; 6] = [
    "filter",
    "eol",
    "working-tree-encoding",
    "text",
    "crlf",
    "ident",
];

/// Converts files as git does, by the attributes of a checkout or a tree.
pub(in crate::jj) struct Converter<'r> {
    git: gix::Repository,
    index: Cow<'r, gix::index::File>,
    attributes: gix::worktree::Stack,
    found: gix::attrs::search::Outcome,
    pipeline: gix::filter::plumbing::Pipeline,
    options: pipeline::Options,
    encoder: Encoder,
    /// Set where the attribute files are those of a tree.
    declared: Option<Declared>,
}

fn declares(path: &str) -> bool {
    path.rsplit('/').next() == Some(ATTRIBUTES)
}

/// Where a move takes an attribute file away, the one that still stands says
/// nothing of the files it writes.
fn source_where(one_goes: bool) -> Source {
    match one_goes {
        true => Source::IdMapping,
        false => Source::IdMappingThenWorktree,
    }
}

/// The attribute files of the tree a move goes to, each looked up when a path
/// below it is first asked about: to find them all is to list the tree.
struct Declared {
    tree: MergedTree,
    source: Source,
    looked_in: HashSet<String>,
    held: index::Entries,
}

impl Declared {
    fn on_the_way(from: &MergedTree, to: &MergedTree) -> Result<Self, VcsError> {
        const WHAT: &str = "compare two trees";
        let mut one_goes = false;
        let mut moved = from.diff(to, &EverythingMatcher);
        while let Some(entry) = moved.next().block_on() {
            let values = entry.values.or_failed(WHAT)?;
            one_goes |= declares(entry.path.as_internal_file_string())
                && file_in(&values.before).is_some()
                && file_in(&values.after).is_none();
        }
        Ok(Self {
            tree: to.clone(),
            source: source_where(one_goes),
            looked_in: HashSet::new(),
            held: index::Entries::new(),
        })
    }

    /// Whether an attribute file above `path` came to be known.
    fn look_above(&mut self, path: &str) -> Result<bool, VcsError> {
        let known = self.held.len();
        let above = path.match_indices('/').map(|(at, _)| &path[..=at]);
        for dir in std::iter::once("").chain(above) {
            if self.looked_in.contains(dir) {
                continue;
            }
            self.looked_in.insert(dir.to_owned());
            let at = format!("{dir}{ATTRIBUTES}");
            let in_jj = RepoPathBuf::from_internal_string(at.as_str()).or_failed("name a file")?;
            let value = self.tree.path_value(&in_jj).block_on();
            if let Some(entry) = file_in(&value.or_failed("read a tree")?) {
                self.held.insert(at, entry);
            }
        }
        Ok(self.held.len() > known)
    }
}

struct Attributes {
    /// One gix does not convert as git does.
    encoding: Option<Encoding>,
    /// An attribute no conversion here is git's for.
    unhonored: Option<String>,
    encoded: Option<String>,
    driver: Option<gix::filter::plumbing::Driver>,
    line_ends: eol::AttributesDigest,
    ident: bool,
}

impl<'r> Converter<'r> {
    pub(in crate::jj) fn of_checkout(git: &gix::Repository) -> Result<Self, VcsError> {
        let index = Cow::Owned(index::open(git)?);
        Self::new(git, index, Source::WorktreeThenIdMapping)
    }

    pub(in crate::jj) fn beside(
        git: &gix::Repository,
        index: &'r gix::index::File,
    ) -> Result<Self, VcsError> {
        Self::new(git, Cow::Borrowed(index), Source::WorktreeThenIdMapping)
    }

    /// By the attribute files `to` holds, for a checkout that holds `from`.
    pub(in crate::jj) fn of_tree(
        git: &gix::Repository,
        from: &MergedTree,
        to: &MergedTree,
    ) -> Result<Self, VcsError> {
        let declared = Declared::on_the_way(from, to)?;
        let mut converter = Self::over(git, declared.held.iter(), declared.source)?;
        converter.declared = Some(declared);
        Ok(converter)
    }

    /// [`Converter::of_tree`], of the files of each.
    pub(in crate::jj) fn of_files(
        git: &gix::Repository,
        from: &index::Entries,
        to: &index::Entries,
    ) -> Result<Self, VcsError> {
        let files = to.iter().filter(|(path, _)| declares(path));
        let one_goes = from
            .keys()
            .any(|path| declares(path) && !to.contains_key(path));
        Self::over(git, files, source_where(one_goes))
    }

    /// By the attribute files among `held` alone, whose other files stand in
    /// for what is staged.
    pub(in crate::jj) fn of_commit(
        git: &gix::Repository,
        held: &index::Entries,
    ) -> Result<Self, VcsError> {
        Self::over(git, held.iter(), Source::IdMapping)
    }

    fn over<'e>(
        git: &gix::Repository,
        held: impl Iterator<Item = (&'e String, &'e (Mode, gix::ObjectId))>,
        source: Source,
    ) -> Result<Self, VcsError> {
        let mut state = gix::index::State::new(git.object_hash());
        for (path, (mode, id)) in held {
            state.dangerously_push_entry(
                Stat::default(),
                *id,
                Flags::from_stage(Stage::Unconflicted),
                *mode,
                BStr::new(path),
            );
        }
        state.sort_entries();
        Self::new(
            git,
            Cow::Owned(gix::index::File::from_state(state, git.index_path())),
            source,
        )
    }

    fn new(
        git: &gix::Repository,
        index: Cow<'r, gix::index::File>,
        source: Source,
    ) -> Result<Self, VcsError> {
        let stack = git
            .attributes_only(&index, source)
            .or_failed("read attributes")?;
        let found = stack.selected_attribute_matches(CONVERTING);
        let options = gix::filter::Pipeline::options(git).or_failed("open the filters")?;
        let (pipeline, attributes) = gix::filter::Pipeline::new(git, stack.detach())
            .or_failed("open the filters")?
            .into_parts();
        Ok(Self {
            git: git.clone(),
            index,
            attributes,
            found,
            pipeline,
            options,
            encoder: Encoder::default(),
            declared: None,
        })
    }

    /// Have the attribute files above `path` read, where they are a tree's.
    /// A filter program that runs already goes on running.
    fn look_above(&mut self, path: &str) -> Result<(), VcsError> {
        let Some(declared) = &mut self.declared else {
            return Ok(());
        };
        if !declared.look_above(path)? {
            return Ok(());
        }
        let mut now = Self::over(&self.git, declared.held.iter(), declared.source)?;
        std::mem::swap(
            self.pipeline.driver_state_mut(),
            now.pipeline.driver_state_mut(),
        );
        std::mem::swap(&mut self.pipeline, &mut now.pipeline);
        std::mem::swap(&mut self.attributes, &mut now.attributes);
        std::mem::swap(&mut self.found, &mut now.found);
        std::mem::swap(&mut self.index, &mut now.index);
        Ok(())
    }

    /// The states of [`CONVERTING`] at `path`, in its order.
    fn states(&mut self, path: &str) -> Result<[StateRef<'_>; 6], VcsError> {
        self.look_above(path)?;
        self.attributes
            .at_entry(path, None, &self.git.objects)
            .or_failed("read attributes")?
            .matching_attributes(&mut self.found);
        let mut states = self.found.iter_selected().map(|m| m.assignment.state);
        Ok(std::array::from_fn(|_| {
            states.next().expect("each attribute asked for is answered")
        }))
    }

    fn attributes_of(&mut self, path: &str) -> Result<Attributes, VcsError> {
        let eol_config = self.options.eol_config;
        let [filter, line_end, encoding, text, crlf, ident] = self.states(path)?;
        let filter = named(filter);
        let line_ends = line_ends([crlf, text], named(line_end).as_deref(), eol_config);
        let encoded = named(encoding);
        let ident = ident == StateRef::Set;
        let (encoding, unhonored) = match (encoding, named(encoding)) {
            (StateRef::Unspecified, _) => (None, None),
            (_, Some(name)) => match Utf::named(&name) {
                Some(utf) => (Some(Encoding::Utf(utf, name)), None),
                None if gix_encodes(&name) => (None, None),
                None => (Some(Encoding::Gits(name)), None),
            },
            _ => (
                None,
                Some("working-tree-encoding without a name".to_owned()),
            ),
        };
        let driver = filter
            .and_then(|name| self.options.drivers.iter().find(|d| d.name == name))
            .cloned();
        Ok(Attributes {
            encoding,
            unhonored,
            encoded,
            driver,
            line_ends,
            ident,
        })
    }

    /// Refuse to write `path`, which git stores as `id`, where an attribute
    /// converts it as nothing here does, or git itself cannot.
    pub(in crate::jj) fn refuse_unhonored(
        &mut self,
        path: &str,
        (mode, id): (Mode, gix::ObjectId),
    ) -> Result<(), VcsError> {
        self.honored(path)?;
        if is_file(mode) && self.asks_git(path)? {
            let stored = index::text(&self.git, id)?;
            self.written(path, &stored)?;
        }
        Ok(())
    }

    /// Whether git itself is run to convert `path`.
    pub(in crate::jj) fn asks_git(&mut self, path: &str) -> Result<bool, VcsError> {
        let encoding = self.attributes_of(path)?.encoding;
        Ok(matches!(encoding, Some(Encoding::Gits(_))))
    }

    /// What git stores already for the file `path`, of an encoding git is asked
    /// for: where the file is not edited, and where it stands as git stores it
    /// and git cannot read that by the encoding.
    pub(in crate::jj) fn held_already(
        &mut self,
        path: &str,
    ) -> Result<Option<gix::ObjectId>, VcsError> {
        if !self.asks_git(path)? {
            return Ok(None);
        }
        let entry = self
            .index
            .entry_by_path_and_stage(BStr::new(path), Stage::Unconflicted)
            .cloned();
        let Some(entry) = entry else {
            return Ok(None);
        };
        if self.edited(path, &entry)?.is_none() {
            return Ok(Some(entry.id));
        }
        let top = self.git.workdir().expect("a checkout has files");
        let file = std::fs::read(top.join(path)).or_failed(&format!("read {path}"))?;
        let holds = self.blob_id(&file)? == entry.id && self.stored(path, &mut &file[..]).is_err();
        Ok(holds.then_some(entry.id))
    }

    /// Refuse a conflict in `path` where git is run to convert it: the markers
    /// and labels in it may be what its encoding has no letters for.
    pub(in crate::jj) fn refuse_a_conflict(&mut self, path: &str) -> Result<(), VcsError> {
        match self.attributes_of(path)?.encoding {
            Some(Encoding::Gits(name)) => Err(failed(
                format!("write the conflict in {path}"),
                format!("rwv writes none by its working-tree-encoding={name}"),
            )),
            _ => Ok(()),
        }
    }

    fn honored(&mut self, path: &str) -> Result<Attributes, VcsError> {
        let attributes = self.attributes_of(path)?;
        match &attributes.unhonored {
            Some(name) => Err(failed(
                format!("convert {path} as git does"),
                format!("its attribute {name} is one rwv does not apply"),
            )),
            None => Ok(attributes),
        }
    }

    /// Whether git may write `path` otherwise than it stores it.
    pub(in crate::jj) fn rewrites(&mut self, path: &str) -> Result<bool, VcsError> {
        let attributes = self.honored(path)?;
        let line_end = attributes.line_ends.to_eol(self.options.eol_config);
        Ok(attributes.encoded.is_some()
            || attributes.ident
            || attributes.driver.is_some()
            || line_end == Some(eol::Mode::CrLf))
    }

    /// Whether git may store the file `path` otherwise than it stands.
    pub(in crate::jj) fn stores_otherwise(&mut self, path: &str) -> Result<bool, VcsError> {
        let attributes = self.attributes_of(path)?;
        Ok(attributes.encoded.is_some()
            || attributes.unhonored.is_some()
            || attributes.ident
            || attributes.driver.is_some()
            || attributes.line_ends != eol::AttributesDigest::Binary)
    }

    /// Whether `held` is a file's content that git would have converted before
    /// it stored it. No for any content git might have stored: a filter that
    /// changes its own output again tells nothing, nor does one that fails.
    pub(in crate::jj) fn is_unconverted(
        &mut self,
        path: &str,
        held: &[u8],
    ) -> Result<bool, VcsError> {
        let Ok(converted) = self.stored(path, &mut &held[..]) else {
            return Ok(false);
        };
        if converted == held {
            return Ok(false);
        }
        // UTF-16 of plain text is UTF-8 too, of the same letters with a NUL beside each.
        let reads_as_utf16 = matches!(self.attributes_of(path)?.encoding, Some(Encoding::Utf(..)))
            && held.contains(&0);
        if !reads_as_utf16 && self.comes_back(path, held) {
            return Ok(false);
        }
        let again = self.stored(path, &mut &converted[..]);
        Ok(again.is_ok_and(|again| again == converted) || self.comes_back(path, &converted))
    }

    /// Whether git stores `stored` again for the file it writes of it.
    fn comes_back(&mut self, path: &str, stored: &[u8]) -> bool {
        self.written(path, stored)
            .and_then(|file| self.stored(path, &mut &file[..]))
            .is_ok_and(|again| again == stored)
    }

    pub(in crate::jj) fn runs_a_program(&mut self, path: &str) -> Result<bool, VcsError> {
        Ok(self.honored(path)?.driver.is_some() || self.asks_git(path)?)
    }

    /// Whether gix reads `path` otherwise than git, or not at all.
    pub(in crate::jj) fn gix_misreads(&mut self, path: &str) -> Result<bool, VcsError> {
        let attributes = self.attributes_of(path)?;
        Ok(attributes.encoding.is_some() || attributes.unhonored.is_some())
    }

    /// What git stores for the file `path`, which holds `from`.
    pub(in crate::jj) fn stored(
        &mut self,
        path: &str,
        mut from: &mut dyn Read,
    ) -> Result<Vec<u8>, VcsError> {
        let what = format!("store {path} as git does");
        let attributes = self.honored(path)?;
        let decoded = match &attributes.encoding {
            Some(encoding) => {
                let bytes = self.driven(path, &attributes, driver::Operation::Clean, from)?;
                Some(self.encoder.decode(path, encoding, &bytes)?)
            }
            None => None,
        };
        let (git, index) = (&self.git, &self.index);
        let mut in_the_index = |buf: &mut Vec<u8>| -> gix::Result<Option<()>> {
            let Some(entry) = index.entry_by_path(BStr::new(path)) else {
                return Ok(None);
            };
            let Some(blob) = git.try_find_object(entry.id)? else {
                return Ok(None);
            };
            buf.clear();
            buf.extend_from_slice(&blob.data);
            Ok(Some(()))
        };
        if let Some(text) = decoded {
            let mut ended = Vec::new();
            let options = eol::convert_to_git::Options {
                round_trip_check: (self.pipeline.options_mut().crlf_roundtrip_check
                    == CrlfRoundTripCheck::Fail)
                    .then_some(eol::convert_to_git::RoundTripCheck::Fail {
                        rela_path: Path::new(path),
                    }),
                config: self.options.eol_config,
            };
            let changed = eol::convert_to_git(
                text.as_bytes(),
                attributes.line_ends,
                &mut ended,
                &mut in_the_index,
                options,
            )
            .or_failed(&what)?;
            return Ok(match changed {
                true => ended,
                false => text.into_bytes(),
            });
        }
        let at = self
            .attributes
            .at_entry(path, None, &git.objects)
            .or_failed("read attributes")?;
        let mut out = Vec::new();
        self.pipeline
            .convert_to_git(
                &mut from,
                Path::new(path),
                &mut |_, found| {
                    at.matching_attributes(found);
                },
                &mut in_the_index,
            )
            .map_err(|e| match (&attributes.encoded, &attributes.driver) {
                (Some(name), None) => not_in_its_encoding(path, name, e),
                _ => failed(&what, format!("{:#}", anyhow::Error::from(e))),
            })?
            .read_to_end(&mut out)
            .or_failed(&what)?;
        Ok(out)
    }

    /// [`Converter::stored`] for a commit: refused, as `git add` refuses it,
    /// where `core.safecrlf` is true and git would not write the line endings
    /// of `path` back as they stand.
    pub(in crate::jj) fn stored_to_commit(
        &mut self,
        path: &str,
        from: &mut dyn Read,
    ) -> Result<Vec<u8>, VcsError> {
        let config = self.git.config_snapshot();
        let is_a_persons = |meta: &gix::config::file::Metadata| meta.source != ConfigSource::Api;
        let checks = config.boolean_filter("core.safecrlf", is_a_persons);
        let is_checked = matches!(checks, Ok(Some(true)));
        if !is_checked {
            return self.stored(path, from);
        }
        let mut held = Vec::new();
        from.read_to_end(&mut held)
            .or_failed(&format!("read {path}"))?;
        self.pipeline.options_mut().crlf_roundtrip_check = CrlfRoundTripCheck::Fail;
        let stored = self.stored(path, &mut &held[..]);
        self.pipeline.options_mut().crlf_roundtrip_check = CrlfRoundTripCheck::Skip;
        if stored.is_err() {
            self.stored(path, &mut &held[..])?;
            return Err(failed(
                format!("store {path}"),
                "core.safecrlf is true, and git would not write its line endings back as they \
                 stand",
            ));
        }
        stored
    }

    /// [`Converter::stored`] with no filter program run.
    pub(in crate::jj) fn stored_unfiltered(
        &mut self,
        path: &str,
        from: &mut dyn Read,
    ) -> Result<Vec<u8>, VcsError> {
        self.look_above(path)?;
        let ours = std::mem::take(&mut self.options.drivers);
        let gixs = std::mem::take(&mut self.pipeline.options_mut().drivers);
        let done = self.stored(path, from);
        self.options.drivers = ours;
        self.pipeline.options_mut().drivers = gixs;
        done
    }

    /// What git writes to the file `path` where it stores `stored`.
    pub(in crate::jj) fn written(
        &mut self,
        path: &str,
        stored: &[u8],
    ) -> Result<Vec<u8>, VcsError> {
        let what = format!("write {path} as git does");
        let attributes = self.honored(path)?;
        if let Some(encoding) = &attributes.encoding {
            let not_text = || failed(&what, "what git stores for it is not UTF-8");
            let text = std::str::from_utf8(stored).map_err(|_| not_text())?;
            let mut ended = Vec::new();
            let changed = eol::convert_to_worktree(
                text.as_bytes(),
                attributes.line_ends,
                &mut ended,
                self.options.eol_config,
            )
            .or_failed(&what)?;
            let text = match changed {
                true => std::str::from_utf8(&ended).map_err(|_| not_text())?,
                false => text,
            };
            let bytes = self.encoder.encode(path, encoding, text)?;
            return self.driven(
                path,
                &attributes,
                driver::Operation::Smudge,
                &mut &bytes[..],
            );
        }
        let at = self
            .attributes
            .at_entry(path, None, &self.git.objects)
            .or_failed("read attributes")?;
        let mut out = Vec::new();
        self.pipeline
            .convert_to_worktree(
                stored,
                BStr::new(path),
                &mut |_, found| {
                    at.matching_attributes(found);
                },
                to_worktree::Options {
                    can_delay: driver::apply::Delay::Forbid,
                    unknown_encoding: to_worktree::UnknownEncoding::Fail,
                },
            )
            .or_failed(&what)?
            .read_to_end(&mut out)
            .or_failed(&what)?;
        Ok(out)
    }

    /// `from` through the filter program of `path`, where it has one.
    fn driven(
        &mut self,
        path: &str,
        attributes: &Attributes,
        operation: driver::Operation,
        mut from: &mut dyn Read,
    ) -> Result<Vec<u8>, VcsError> {
        let what = format!("run the filter of {path}");
        let mut out = Vec::new();
        if let Some(driver) = &attributes.driver {
            let context = driver::apply::Context {
                rela_path: BStr::new(path),
                ref_name: None,
                treeish: None,
                blob: None,
            };
            let filtered = self
                .pipeline
                .driver_state_mut()
                .apply(driver, &mut from, operation, context)
                .or_failed(&what)?;
            if let Some(mut filtered) = filtered {
                filtered.read_to_end(&mut out).or_failed(&what)?;
                return Ok(out);
            }
        }
        from.read_to_end(&mut out).or_failed(&what)?;
        Ok(out)
    }

    /// Whether the file `path` is edited against its index `entry`: `Some(true)`
    /// where no file is left of it.
    pub(in crate::jj) fn edited(
        &mut self,
        path: &str,
        entry: &gix::index::Entry,
    ) -> Result<Option<bool>, VcsError> {
        let top = self.git.workdir().expect("a checkout has files");
        let at = top.join(path);
        let meta = match at.symlink_metadata() {
            Ok(meta) if index::cut_off_by(top, path).is_none() => meta,
            _ => return Ok(Some(true)),
        };
        if meta.is_symlink() && entry.mode == Mode::SYMLINK {
            let target = std::fs::read_link(&at).or_failed(&format!("read {path}"))?;
            return Ok(
                (self.blob_id(target.as_os_str().as_encoded_bytes())? != entry.id).then_some(false),
            );
        }
        if !meta.is_file() {
            return Ok(Some(meta.is_dir()));
        }
        let options = self.git.stat_options().or_failed("read git's settings")?;
        let as_git_left_it = stat_of(&at).is_some_and(|now| {
            entry.stat.matches(&now, options)
                && !entry.stat.is_racy(self.index.timestamp(), options)
        });
        if as_git_left_it {
            return Ok(None);
        }
        let was_executable = entry.mode == Mode::FILE_EXECUTABLE;
        if modes::on_disk(&self.git, &meta).is_some_and(|now| now != was_executable) {
            return Ok(Some(false));
        }
        file_reads::is_read(&at);
        let mut file = std::fs::File::open(&at).or_failed(&format!("read {path}"))?;
        // A file git cannot store reads as edited in `git status` too.
        let Ok(stored) = self.stored(path, &mut file) else {
            return Ok(Some(false));
        };
        Ok((self.blob_id(&stored)? != entry.id).then_some(false))
    }

    fn blob_id(&self, content: &[u8]) -> Result<gix::ObjectId, VcsError> {
        gix::objs::compute_hash(self.git.object_hash(), gix::objs::Kind::Blob, content)
            .or_failed("name a file's content")
    }
}

impl Drop for Converter<'_> {
    fn drop(&mut self) {
        let _ = self
            .pipeline
            .driver_state_mut()
            .shutdown(shutdown::Mode::WaitForProcesses);
    }
}

fn named(state: StateRef<'_>) -> Option<String> {
    match state {
        StateRef::Value(value) => Some(value.as_bstr().to_string()),
        _ => None,
    }
}

/// Whether gix's encoding of this name is the one iconv has under it: gix goes
/// by the web's labels, which put a Windows code page under names such as
/// ISO-8859-1, and decode some encodings they never write.
fn gix_encodes(name: &str) -> bool {
    let known = gix::filter::plumbing::encoding::Encoding::for_label(name.as_bytes());
    known.is_some_and(|known| {
        known.output_encoding() == known
            && known
                .name()
                .strip_prefix("windows-")
                .is_none_or(|code_page| name.contains(code_page))
    })
}

fn line_ends(
    text: [StateRef<'_>; 2],
    line_end: Option<&str>,
    config: eol::Configuration,
) -> eol::AttributesDigest {
    use eol::AttributesDigest as Digest;
    let stated = text
        .into_iter()
        .find_map(|state| match (state, named(state).as_deref()) {
            (StateRef::Set, _) => Some(Digest::Text),
            (StateRef::Unset, _) => Some(Digest::Binary),
            (_, Some("input")) => Some(Digest::TextInput),
            (_, Some("auto")) => Some(Digest::TextAuto),
            _ => None,
        });
    match (stated, line_end) {
        (Some(Digest::Binary), _) => Digest::Binary,
        (Some(Digest::TextAuto), Some("lf")) => Digest::TextAutoInput,
        (Some(Digest::TextAuto), Some("crlf")) => Digest::TextAutoCrlf,
        (_, Some("lf")) => Digest::TextInput,
        (_, Some("crlf")) => Digest::TextCrlf,
        (Some(Digest::Text), _) => config.to_eol().into(),
        (Some(stated), _) => stated,
        (None, _) => config.auto_crlf.into(),
    }
}

pub(in crate::jj) fn stat_of(at: &Path) -> Option<Stat> {
    let meta = gix::index::fs::Metadata::from_path_no_follow(at).ok()?;
    Stat::from_fs(&meta).ok()
}

pub(in crate::jj) fn is_file(mode: Mode) -> bool {
    mode == Mode::FILE || mode == Mode::FILE_EXECUTABLE
}

fn entry_of(value: &TreeValue) -> Option<(Mode, gix::ObjectId)> {
    match value {
        TreeValue::File { id, executable, .. } => Some((
            match executable {
                true => Mode::FILE_EXECUTABLE,
                false => Mode::FILE,
            },
            gix::ObjectId::from_bytes_or_panic(id.as_bytes()),
        )),
        _ => None,
    }
}

/// What stands at a path that is a file on each side holding it, by the first
/// side.
fn file_in(value: &MergedTreeValue) -> Option<(Mode, gix::ObjectId)> {
    let sides: Option<Vec<_>> = value.iter().flatten().map(entry_of).collect();
    let first = value.adds().flatten().next().and_then(entry_of);
    sides.and(first)
}

/// The files of `tree`, each as [`file_in`] takes it.
pub(in crate::jj) fn files_of(
    git: &gix::Repository,
    tree: &MergedTree,
) -> Result<index::Entries, VcsError> {
    if let Some(id) = tree.tree_ids().as_resolved() {
        let id = gix::ObjectId::from_bytes_or_panic(id.as_bytes());
        let mut files = index::entries_of_tree(git, id)?;
        files.retain(|_, (mode, _)| is_file(*mode));
        return Ok(files);
    }
    let mut files = index::Entries::new();
    let mut entries = tree.entries();
    while let Some((path, value)) = entries.next().block_on() {
        let value = value.or_failed("read a merged tree")?;
        if let Some(first) = file_in(&value) {
            files.insert(path.as_internal_file_string().to_owned(), first);
        }
    }
    Ok(files)
}
