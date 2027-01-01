//! What is written down of rwv's own files, so that a later run can tell them
//! from a person's.

use super::change::{PathAt, Region, RegionAt};
use super::facts::{AtPath, Digest, Parts, PathTexts, Versions, WouldWrite, Written};
use super::parts::ProjectFiles;
use super::readers::texts;
use super::regions::PartLeft;
use crate::manifest::{LockFile, Manifest};
use crate::owned_state::{edit_own_texts, owned_digest, OwnTexts, PinSetBy, PinWritten};
use crate::vcs::{Standing, Vcs};
use crate::views::Views;
use crate::workspace::{member_checkout_dir, WorkweaveMarker};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

impl OwnTexts {
    fn put(&mut self, of: &Written, digest: String) {
        let Some(path) = of.name() else { return };
        match of {
            Written::File(_) => {
                self.files.insert(path.to_owned(), digest);
            }
            Written::Region(RegionAt {
                region: Region::Managed(integration),
                ..
            }) => {
                let of_file = self.regions.entry(path.to_owned()).or_default();
                of_file.insert(integration.clone(), Some(digest));
            }
            Written::Region(_) => {}
        }
    }
}

/// What notes made in the place of ones that didn't read say: of each pin that
/// no commit has, that nobody knows who set it, and of each part of a file, that
/// nobody knows who wrote it.
pub(crate) fn made_anew(files: &ProjectFiles) -> anyhow::Result<OwnTexts> {
    let dir = files.at().0.as_path();
    let views = crate::views::Views::new();
    let vcs = crate::vcs::project_vcs();
    let committed = crate::repin::pins_of(crate::lock::committed_lock(&*vcs, &views, dir).as_ref());
    let stands = LockFile::from_state(&LockFile::path_in(dir)).ok();
    let uncommitted = crate::repin::pins_of(stands.as_ref()).into_iter();
    let pins = uncommitted
        .map(|(member, pin)| {
            let (over, set_by) = (committed.get(&member).cloned(), PinSetBy::Unknown);
            (member, PinWritten { pin, over, set_by })
        })
        .filter(|(_, noted)| noted.over.as_ref() != Some(&noted.pin));
    let mut own = OwnTexts {
        pins: pins.collect(),
        ..OwnTexts::default()
    };
    for (path, integration) in files.standing_parts()? {
        own.regions
            .entry(path)
            .or_default()
            .insert(integration, None);
    }
    Ok(own)
}

/// The integrations have just written what they write themselves, but for the
/// parts that were `left`: what rwv last wrote there is what it was.
pub(crate) fn authored(files: &ProjectFiles, left: &[PartLeft]) -> anyhow::Result<()> {
    edit_own_texts(&files.at().0, to_note_authored(files, left)?)
}

/// What [`authored`] writes down, for a caller that writes it with more.
pub(crate) fn to_note_authored<'a>(
    files: &ProjectFiles,
    left: &'a [PartLeft],
) -> anyhow::Result<impl FnOnce(&mut OwnTexts) + 'a> {
    Ok(noting(files, left, files.standing()?, |_| true))
}

/// What [`authored`] writes down of the files in `texts`, once they hold what
/// they have there. What is noted of any other stays: nobody looked at it.
pub(crate) fn as_authored<'a>(
    files: &ProjectFiles,
    left: &'a [PartLeft],
    texts: &'a BTreeMap<String, Option<Vec<u8>>>,
) -> anyhow::Result<impl FnOnce(&mut OwnTexts) + 'a> {
    let then = files.once_they_hold(texts)?;
    let standing = then.standing_with(&|path| Ok(texts.get(path).cloned().flatten()))?;
    Ok(noting(files, left, standing, |path| {
        texts.contains_key(path)
    }))
}

fn noting<'a>(
    files: &ProjectFiles,
    left: &'a [PartLeft],
    mut standing: BTreeMap<Written, Digest>,
    is_looked_at: impl Fn(&str) -> bool + 'a,
) -> impl FnOnce(&mut OwnTexts) + 'a {
    let (generated, by_rwv) = (files.generated(), files.by_rwv());
    standing.retain(|of, _| match of {
        Written::File(_) => of.name().is_some_and(|path| by_rwv.contains(path)),
        Written::Region(at) => left.iter().all(|left| left.at != *at),
    });
    move |own: &mut OwnTexts| {
        own.regions.retain(|path, of_file| {
            if !is_looked_at(path) {
                return true;
            }
            let is_left = |integration: &str| {
                let mut left = left
                    .iter()
                    .filter(|left| left.path().as_text() == Some(path.as_str()));
                left.any(|left| left.integration() == integration)
            };
            of_file.retain(|integration, _| is_left(integration));
            !of_file.is_empty()
        });
        for part in left.iter().filter(|part| part.is_for_no_notes()) {
            let Some(path) = part.path().as_text().filter(|path| is_looked_at(path)) else {
                continue;
            };
            let of_file = own.regions.entry(path.to_owned()).or_default();
            of_file.entry(part.integration().to_owned()).or_insert(None);
        }
        own.files.retain(|name, _| {
            name == LockFile::FILE_NAME || generated.contains_key(name) || !is_looked_at(name)
        });
        for (of, digest) in &standing {
            own.put(of, digest.to_record());
        }
    }
}

/// `names` were copied from the project another workspace has, or are what a
/// tool wrote at the root.
pub(crate) fn carried(files: &ProjectFiles, names: &[String]) -> anyhow::Result<()> {
    let standing = files.standing()?;
    edit_own_texts(&files.at().0, |own| {
        for (of, digest) in &standing {
            if names.iter().any(|name| of.name() == Some(name)) {
                own.put(of, digest.to_record());
            }
        }
    })
}

/// The files as they stood before rwv ran the tools of the integrations: what
/// differs once they are done is what they wrote.
pub(crate) struct Window<'a> {
    files: ProjectFiles<'a>,
    before: BTreeMap<Written, Digest>,
}

impl<'a> Window<'a> {
    pub(crate) fn open(files: ProjectFiles<'a>) -> anyhow::Result<Self> {
        let before = files.standing()?;
        Ok(Self { files, before })
    }

    /// Returns the files that differ.
    pub(crate) fn close(self) -> anyhow::Result<BTreeSet<String>> {
        self.close_beside(&BTreeSet::new())
    }

    /// [`Self::close`] where a tool may have written over one of `held`, which
    /// stays the person's.
    pub(crate) fn close_beside(self, held: &BTreeSet<String>) -> anyhow::Result<BTreeSet<String>> {
        let mut written = self.files.standing()?;
        written.retain(|of, digest| {
            let is_held =
                matches!(of, Written::File(_)) && of.name().is_some_and(|path| held.contains(path));
            !is_held && self.before.get(of) != Some(digest)
        });
        edit_own_texts(&self.files.at().0, |own| {
            for (of, digest) in &written {
                own.put(of, digest.to_record());
            }
        })?;
        let files = written.keys().filter_map(Written::name);
        Ok(files.map(str::to_owned).collect())
    }
}

/// What can be told of a project whose files were written by an rwv that wrote
/// nothing down of them.
#[derive(Debug, Default)]
pub(crate) struct Told {
    pub(crate) own: OwnTexts,
    /// rwv's by their marker or their integration, and not as rwv has them:
    /// their texts are to be kept before they count as what rwv last wrote.
    pub(crate) changed_files: Vec<String>,
    pub(crate) changed_regions: Vec<String>,
    /// Nothing says that these are rwv's.
    pub(crate) maybe_theirs: Vec<String>,
    /// In a copy, and no file, folder or link: not looked at.
    pub(crate) left_out: Vec<PathBuf>,
    /// Something of rwv's stands there that no commit has.
    pub(crate) uncommitted: bool,
}

impl Told {
    /// Where nothing can be told but what such an rwv wrote down itself.
    pub(crate) fn of_accepted(accepted: BTreeMap<String, String>) -> Self {
        let mut told = Self::default();
        told.own.files = accepted;
        told
    }

    /// Take no changed text for rwv's, where none of them could be kept.
    pub(crate) fn leave_changed_to_the_person(&mut self) {
        for path in &self.changed_files {
            self.own.files.remove(path);
        }
        for path in &self.changed_regions {
            self.own.regions.remove(path);
        }
        self.maybe_theirs.append(&mut self.changed_regions);
        self.maybe_theirs.append(&mut self.changed_files);
    }

    /// Every file with a text that is to be kept first.
    pub(crate) fn changed(&self) -> impl Iterator<Item = &str> {
        let changed = self.changed_regions.iter().chain(&self.changed_files);
        changed.map(String::as_str)
    }
}

/// `accepted` are the digests such an rwv did write down of generated files.
pub(crate) fn told(
    vcs: &dyn Vcs,
    views: &Views,
    files: &ProjectFiles,
    manifest: &Manifest,
    workspace: &Path,
    accepted: BTreeMap<String, String>,
) -> anyhow::Result<Told> {
    let mut told = Told::default();
    let files_at = match &views.checkout(vcs, &files.at().0)?.standing {
        Standing::Behind { files_at } => Some(files_at.clone()),
        Standing::Current { .. } | Standing::Unknown(_) => None,
    };
    let seen = texts(
        vcs,
        files.at(),
        files_at.as_ref(),
        &BTreeSet::new(),
        Some(files),
    )
    .ok();
    for (of, digest) in files.standing()? {
        let Some(path) = of.name() else { continue };
        let as_committed = match seen.as_ref().map(|seen| seen.at(&of.path().path)) {
            Some(AtPath::AsCommitted) => true,
            Some(AtPath::Differs(PathTexts::Ignored { .. })) => {
                told.own.put(&of, digest.to_record());
                continue;
            }
            Some(AtPath::Differs(PathTexts::Compared { versions, .. })) => {
                versions_of(&of, versions).is_some_and(|v| v.file == v.committed)
            }
            _ => false,
        };
        told.uncommitted |= !as_committed;
        let is_accepted = matches!(&of, Written::File(_)) && accepted.contains_key(path);
        let is_rwvs = as_committed || is_accepted || {
            let now = files.would_write(&of).ok();
            matches!(now, Some(WouldWrite::Generated { now: Some(now), .. }) if now == digest)
        };
        if !is_rwvs {
            match (&seen, &of) {
                (None, _) => {
                    told.maybe_theirs.push(path.to_owned());
                    continue;
                }
                (_, Written::File(_)) => told.changed_files.push(path.to_owned()),
                (_, Written::Region(_)) => told.changed_regions.push(path.to_owned()),
            }
        }
        told.own.put(&of, digest.to_record());
    }
    told.own.files.extend(accepted);
    let recorded = vcs
        .untouched()
        .recorded(files.at(), LockFile::FILE_NAME, files_at.as_ref());
    let committed = recorded.ok().and_then(|recorded| recorded.committed);
    tell_of_the_lock(views, files, manifest, workspace, committed, &mut told)?;
    tell_of_the_copies(manifest, workspace, &mut told)?;
    Ok(told)
}

fn versions_of<'a>(of: &Written, versions: &'a Parts<Versions>) -> Option<&'a Versions> {
    match (of, versions) {
        (Written::Region(at), Parts::Split { rwvs, .. }) => rwvs.get(&at.region),
        (_, Parts::Whole(versions)) => Some(versions),
        (Written::File(_), Parts::Split { .. }) => None,
    }
}

/// A pin nobody committed is rwv's where it's the commit the member stands on,
/// for `rwv lock` would record just that.
fn tell_of_the_lock(
    views: &Views,
    files: &ProjectFiles,
    manifest: &Manifest,
    workspace: &Path,
    committed: Option<Vec<u8>>,
    told: &mut Told,
) -> anyhow::Result<()> {
    let dir = &files.at().0;
    let Ok(text) = LockFile::path_in(dir).read_to_string() else {
        return Ok(());
    };
    let committed = committed.and_then(|text| String::from_utf8(text).ok());
    if committed.as_deref().is_some_and(|committed| {
        owned_digest(committed.as_bytes()) == owned_digest(text.as_bytes())
    }) {
        return Ok(());
    }
    let Ok(lock) = LockFile::from_json_str(&text) else {
        told.maybe_theirs.push(LockFile::FILE_NAME.to_owned());
        return Ok(());
    };
    told.uncommitted = true;
    let digest = owned_digest(text.as_bytes());
    if owned_digest(crate::lock::render(&lock)?.as_bytes()) == digest {
        told.own
            .files
            .insert(LockFile::FILE_NAME.to_owned(), digest);
    }
    let committed = committed.and_then(|text| LockFile::from_json_str(&text).ok());
    let marker = WorkweaveMarker::read(workspace)?;
    let primary = marker.as_ref().map(|marker| marker.primary().as_path());
    for (member, entry) in lock.iter_entries() {
        let over = committed.as_ref().and_then(|lock| lock.get_entry(member));
        let over = over.map(|entry| entry.version.clone());
        if over.as_ref() == Some(&entry.version) {
            continue;
        }
        let checkout = member_checkout_dir(member, primary.unwrap_or(workspace), Some(workspace));
        let stands_on_it = manifest.get_entry(member).is_some_and(|listed| {
            let vcs = crate::vcs::vcs_for(listed.vcs_type);
            let head = views.head(vcs.as_ref(), checkout.path());
            head.is_ok_and(|head| *head.id() == entry.version)
        });
        if stands_on_it {
            let pin = entry.version.clone();
            let set_by = PinSetBy::Rwv;
            let noted = PinWritten { pin, over, set_by };
            told.own.pins.insert(member.clone(), noted);
        } else {
            let pin = format!("the pin of {member} in {}", LockFile::FILE_NAME);
            told.maybe_theirs.push(pin);
        }
    }
    Ok(())
}

fn tell_of_the_copies(
    manifest: &Manifest,
    workspace: &Path,
    told: &mut Told,
) -> anyhow::Result<()> {
    let Some(marker) = WorkweaveMarker::read(workspace)? else {
        return Ok(());
    };
    let entries = manifest.workweave.iter().flat_map(|config| &config.copy);
    for entry in entries {
        let at = workspace.join(entry);
        if at.symlink_metadata().is_err() {
            continue;
        }
        told.uncommitted = true;
        let source = marker.parent().as_path().join(entry);
        let made = crate::workweave::digest_of_copy(&at).ok();
        let source = crate::workweave::digest_of_copy(&source).ok();
        match (made, source) {
            (Some((made, left_out)), Some((of_source, _))) if made == of_source => {
                told.own.copies.insert(entry.clone(), made);
                told.left_out.extend(left_out);
            }
            _ => told.maybe_theirs.push(entry.clone()),
        }
    }
    Ok(())
}

impl Written {
    fn path(&self) -> &PathAt {
        match self {
            Self::File(at) => at,
            Self::Region(at) => &at.file,
        }
    }

    /// Text wherever rwv writes it.
    fn name(&self) -> Option<&str> {
        self.path().path.as_text()
    }
}
