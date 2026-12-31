//! `rwv.lock` beside `rwv.toml`: the same change in each place where it stands.

use super::as_text;
use super::checkout::{InEach, ProjectAt, Texts, Turn};
use crate::lock::{lock_held, render, LockSite};
use crate::manifest::LockFile;
use crate::owned_state::OwnTexts;
use crate::repin::Naming;
use crate::vcs::Annotation;

/// What a lock in the commit that does not read does to the change.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BrokenLock {
    Refuses,
    /// A pin set over it is how one comes back.
    GivesWay,
}

/// What the change makes of the lock.
pub(super) struct Relocked {
    pub(super) turn: Turn,
    /// Where the file comes to another text.
    pub(super) written: Option<Written>,
    /// The lock in the commit, as it was and as the change makes it.
    pub(super) committed: Option<LockFile>,
    pub(super) committed_then: LockFile,
    /// What is marked for commit does not read, and stays.
    pub(super) is_marked_unread: bool,
}

impl Relocked {
    /// The trailers of a commit that moves pins so.
    pub(super) fn repins(&self, naming: &Naming) -> Vec<Annotation> {
        crate::repin::repins_between(self.committed.as_ref(), &self.committed_then, naming)
    }
}

/// The lock in the file as rwv writes it, and what stood there.
pub(super) struct Written {
    pub(super) text: Vec<u8>,
    pub(super) then: LockFile,
    pub(super) was: Option<LockFile>,
    pub(super) committed: Option<LockFile>,
}

impl Written {
    pub(super) fn note(&self, own: &mut OwnTexts) {
        let (was, committed) = (self.was.as_ref(), self.committed.as_ref());
        own.notes_lock(&self.text, &self.then, was, committed);
    }
}

type Edited = (Option<Vec<u8>>, LockFile);

/// `text`, which `was` reads as, once `edit` has changed it. One that it leaves
/// as it was keeps its bytes, and none comes of nothing.
fn edited(
    text: Option<&Vec<u8>>,
    was: Option<LockFile>,
    edit: &dyn Fn(&mut LockFile),
) -> anyhow::Result<Edited> {
    let was = was.unwrap_or(LockFile {
        repositories: Default::default(),
    });
    let mut then = was.clone();
    edit(&mut then);
    let new = render(&then)?;
    if new == render(&was)? {
        return Ok((text.cloned(), then));
    }
    let new = with_line_ends_of(text.map(Vec::as_slice), new);
    Ok((Some(new.into_bytes()), then))
}

pub(super) fn with_line_ends_of(text: Option<&[u8]>, new: String) -> String {
    let has_crlf = text.is_some_and(|text| text.windows(2).any(|two| two == b"\r\n"));
    match has_crlf {
        true => new.replace('\n', "\r\n"),
        false => new,
    }
}

impl ProjectAt<'_> {
    /// `rwv.lock`, which stands as `from`, with `edit` in each text that it has. One in
    /// the file that does not read is refused.
    pub(super) fn relocked(
        &self,
        from: Texts,
        broken: BrokenLock,
        edit: &dyn Fn(&mut LockFile),
    ) -> anyhow::Result<Relocked> {
        let read = |text: &Option<Vec<u8>>, site| {
            let text = text.as_deref().map(as_text).transpose()?;
            lock_held(text, &self.at.0, site)
        };
        let was = read(&from.file, LockSite::Checkout)?;
        let committed = match read(&from.committed, LockSite::Head) {
            Err(_) if broken == BrokenLock::GivesWay => None,
            read => read?,
        };
        let (file, then) = edited(from.file.as_ref(), was.clone(), edit)?;
        let (new, committed_then) = edited(from.committed.as_ref(), committed.clone(), edit)?;
        let mut is_marked_unread = false;
        let staged = match &from.staged {
            staged if *staged == from.committed => new.clone(),
            None => None,
            Some(staged) => {
                let marked = as_text(staged).and_then(LockFile::from_json_str);
                is_marked_unread = marked.is_err();
                match marked {
                    Ok(marked) => edited(Some(staged), Some(marked), edit)?.0,
                    Err(_) => Some(staged.clone()),
                }
            }
        };
        let written = file.clone().filter(|_| file != from.file);
        let written = written.map(|text| Written {
            text,
            then,
            was,
            committed: committed.clone(),
        });
        let to = InEach {
            committed: new,
            staged,
            file,
        };
        Ok(Relocked {
            turn: Turn::new(LockFile::FILE_NAME.to_owned(), from, to),
            written,
            committed,
            committed_then,
            is_marked_unread,
        })
    }
}
