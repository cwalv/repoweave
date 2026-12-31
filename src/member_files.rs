//! What the integrations read of the members: a member's own manifest decides
//! what rwv writes into a file of the project, so a plan has to know which of
//! them it went by.

use crate::manifest::RepoPath;
use crate::path_spelling::{by_name, native_relative, CanonicalPath};
use crate::plan::snapshot::{said, Snapshot};
use crate::plan::{Content, FileAt};
use crate::tree_path::TreePath;
use crate::whose::change::{CheckoutAt, PathAt};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Who reads a member's file for an integration.
pub trait ReadsFiles {
    /// The bytes of the file at `at`, `None` where nothing stands there.
    fn bytes(&self, at: &Path) -> io::Result<Option<Vec<u8>>>;

    fn stands(&self, at: &Path) -> bool {
        !matches!(self.bytes(at), Ok(None))
    }
}

/// The disk as it stands, for a verb that writes as it goes.
pub struct OnDisk;

impl ReadsFiles for OnDisk {
    fn bytes(&self, at: &Path) -> io::Result<Option<Vec<u8>>> {
        use io::ErrorKind::{NotADirectory, NotFound};
        match std::fs::read(at) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if matches!(e.kind(), NotFound | NotADirectory) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn stands(&self, at: &Path) -> bool {
        at.exists()
    }
}

const LINKS_THAT_LEAD_ANYWHERE: usize = 40;

/// A plan is made anew where a file it read here is another one by the time it
/// is written.
impl ReadsFiles for Snapshot<'_> {
    fn bytes(&self, at: &Path) -> io::Result<Option<Vec<u8>>> {
        let mut at = at.to_path_buf();
        for _ in 0..LINKS_THAT_LEAD_ANYWHERE {
            let (Some(folder), Some(name)) = (at.parent(), at.file_name()) else {
                break;
            };
            let folder = CanonicalPath::of(folder).as_path().to_path_buf();
            let file = FileAt::InCheckout(PathAt {
                checkout: CheckoutAt(folder.clone()),
                path: TreePath::of_text(&name.to_string_lossy()),
            });
            match self.content_of(&file) {
                Ok(None) => return Ok(None),
                Ok(Some(Content::Text(bytes))) => return Ok(Some(bytes.0)),
                Ok(Some(Content::Link(leads))) => at = folder.join(leads),
                Ok(Some(Content::Digest(_))) => unreachable!("what is read has its text"),
                Err(why) => return Err(io::Error::other(said(&why))),
            }
        }
        Err(io::Error::other(format!("{} leads nowhere", at.display())))
    }
}

/// Each file read once. Made for one look, for it never sees what is saved
/// afterwards.
pub(crate) struct InOneLook<'a> {
    reads: &'a dyn ReadsFiles,
    had: RefCell<HashMap<PathBuf, Option<Vec<u8>>>>,
}

impl<'a> InOneLook<'a> {
    pub(crate) fn new(reads: &'a dyn ReadsFiles) -> Self {
        let had = RefCell::default();
        Self { reads, had }
    }
}

impl ReadsFiles for InOneLook<'_> {
    fn bytes(&self, at: &Path) -> io::Result<Option<Vec<u8>>> {
        if let Some(had) = self.had.borrow().get(at) {
            return Ok(had.clone());
        }
        let bytes = self.reads.bytes(at)?;
        let mut had = self.had.borrow_mut();
        had.insert(at.to_path_buf(), bytes.clone());
        Ok(bytes)
    }
}

/// A member whose folder a plan puts in its place, where nothing stands until then,
/// and where it stands now.
#[derive(Clone)]
pub(crate) struct Coming {
    /// Its place as the weave spells it, and as its links lead there.
    places: [PathBuf; 2],
    stands: PathBuf,
}

impl Coming {
    pub(crate) fn new(root: &Path, member: &RepoPath, stands: PathBuf) -> Self {
        let place = root.join(member.as_path());
        let led = CanonicalPath::of(&place).as_path().to_path_buf();
        let places = [place, led];
        Self { places, stands }
    }

    fn below<'p>(&self, at: &'p Path) -> Option<&'p Path> {
        self.places.iter().find_map(|it| at.strip_prefix(it).ok())
    }

    /// Whether `at` may lead into its place. No link leads there but by a folder
    /// above it, so the place's own name stands in each path that does.
    fn may_have(&self, at: &Path) -> bool {
        let name = self.places[0].file_name();
        at.iter().any(|part| Some(part) == name)
    }
}

/// The files below the weave's root that are the members', each by its path from
/// there.
#[derive(Clone, Copy)]
pub struct MemberFiles<'a> {
    root: &'a Path,
    reads: &'a dyn ReadsFiles,
    coming: Option<&'a Coming>,
}

impl<'a> MemberFiles<'a> {
    pub fn new(root: &'a Path, reads: &'a dyn ReadsFiles) -> Self {
        Self {
            root,
            reads,
            coming: None,
        }
    }

    /// The same, with the files of the member that is `coming` read where it stands
    /// until then. They are named and told apart by its place all the same.
    pub(crate) fn once_come(self, coming: Option<&'a Coming>) -> Self {
        Self { coming, ..self }
    }

    pub fn on_disk(root: &'a Path) -> Self {
        Self::new(root, &OnDisk)
    }

    fn at(&self, path: &str) -> PathBuf {
        self.root.join(native_relative(path))
    }

    pub(crate) fn root(&self) -> &'a Path {
        self.root
    }

    /// Where what is to stand at `at` stands now.
    fn stands<'p>(&self, at: &'p Path) -> Cow<'p, Path> {
        let Some(coming) = self.coming.filter(|it| it.may_have(at)) else {
            return Cow::Borrowed(at);
        };
        let has_no_way_up =
            |below: &&Path| !below.components().any(|it| it == Component::ParentDir);
        if let Some(below) = coming.below(at).filter(has_no_way_up) {
            return Cow::Owned(coming.stands.join(below));
        }
        match coming.below(self.leads_to(at).as_path()) {
            Some(below) => Cow::Owned(coming.stands.join(below)),
            None => Cow::Borrowed(at),
        }
    }

    /// Where `at` leads, to tell one place from another.
    pub(crate) fn leads_to(&self, at: &Path) -> CanonicalPath {
        match self.coming.and_then(|coming| coming.below(at)) {
            Some(_) => CanonicalPath::of(&by_name(at)),
            None => CanonicalPath::of(at),
        }
    }

    pub fn text(&self, path: &str) -> io::Result<String> {
        self.text_at(&self.at(path))
    }

    /// [`text`](Self::text) of a file that a walk up from a member came to.
    pub fn text_at(&self, at: &Path) -> io::Result<String> {
        let bytes = self.reads.bytes(&self.stands(at))?;
        let bytes = bytes.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    pub fn has(&self, path: &str) -> bool {
        self.reads.stands(&self.stands(&self.at(path)))
    }

    /// Whether anything stands at `path`, as [`has_folder`](Self::has_folder) has it.
    pub(crate) fn stands_on_disk(&self, path: &str) -> bool {
        self.stands(&self.at(path)).exists()
    }

    /// Whether a folder stands at `path`. No plan knows that it went by this.
    pub fn has_folder(&self, path: &str) -> bool {
        self.stands(&self.at(path)).is_dir()
    }

    /// The names of the folders in `path`, as [`has_folder`](Self::has_folder)
    /// has them.
    pub fn folders_in(&self, path: &str) -> Vec<String> {
        let entries = std::fs::read_dir(self.stands(&self.at(path)))
            .into_iter()
            .flatten();
        let folders = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()));
        folders
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect()
    }

    /// `path` as a message names it.
    pub fn named(&self, path: &str) -> String {
        self.at(path).display().to_string()
    }

    /// Where `path` lies, to tell one place from another.
    pub fn place(&self, path: &str) -> CanonicalPath {
        self.leads_to(&self.at(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Asked(RefCell<Vec<PathBuf>>);

    impl ReadsFiles for Asked {
        fn bytes(&self, at: &Path) -> io::Result<Option<Vec<u8>>> {
            self.0.borrow_mut().push(at.to_path_buf());
            Ok((at == Path::new("there")).then(Vec::new))
        }
    }

    #[test]
    fn one_look_reads_each_file_once_and_the_next_reads_it_again() {
        let asked = Asked::default();
        for _ in 0..2 {
            let look = InOneLook::new(&asked);
            for _ in 0..3 {
                assert!(look.stands(Path::new("there")));
                assert_eq!(look.bytes(Path::new("there")).unwrap(), Some(Vec::new()));
                assert!(!look.stands(Path::new("gone")));
            }
        }
        let asked = asked.0.into_inner();
        assert_eq!(asked, ["there", "gone", "there", "gone"].map(PathBuf::from));
    }
}
