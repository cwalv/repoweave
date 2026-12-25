//! Encodings nothing here converts, such as ISO-8859-1: git is asked for each
//! file, in a repository of its own where no other attribute and no setting of
//! the user's repository has a say.

use super::encoding::Utf;
use super::filters::{self, Converter};
use super::index;
use crate::jj::{by_git, failed, OrFailed};
use crate::vcs::VcsError;
use crate::workspace::quoted;
use gix::bstr::BStr;
use gix::index::entry::Stage;
use std::fmt::Display;
use std::path::Path;

/// A file's `working-tree-encoding`, by who converts it, with the name the
/// attribute gives it.
pub(super) enum Encoding {
    Utf(Utf, String),
    Gits(String),
}

/// That the file `path` holds what its encoding `name` cannot be read by, as
/// `why` says: git refuses to store it too.
pub(super) fn not_in_its_encoding(path: &str, name: &str, why: impl Display) -> VcsError {
    failed(
        format!("store {path} as git does"),
        format!(
            "git cannot store it either, for it does not read by its attribute \
             working-tree-encoding={name}: {why}. Save it in that encoding or correct the \
             attribute, then run the command again"
        ),
    )
}

#[derive(Default)]
pub(super) struct Encoder {
    /// Dropped before the directory it is in.
    apart: Option<(gix::Repository, tempfile::TempDir)>,
}

impl Encoder {
    /// The text of the file `path`, which holds `bytes`.
    pub(super) fn decode(
        &mut self,
        path: &str,
        encoding: &Encoding,
        bytes: &[u8],
    ) -> Result<String, VcsError> {
        let what = format!("store {path} as git does");
        let name = match encoding {
            Encoding::Utf(utf, name) => {
                let read = utf.decode(bytes);
                return read.ok_or_else(|| {
                    not_in_its_encoding(
                        path,
                        name,
                        "it is no valid text of that encoding, byte order mark included",
                    )
                });
            }
            Encoding::Gits(name) => name,
        };
        let (apart, top) = self.apart(name).map_err(|e| failed(&what, e))?;
        let id = by_git::store_a_file(top, path, bytes).map_err(|e| match e {
            VcsError::Failed {
                ran: true, detail, ..
            } => not_in_its_encoding(path, name, detail),
            e => failed(&what, e),
        })?;
        String::from_utf8(index::text(apart, id)?).or_failed(&what)
    }

    /// What the file `path` holds where its text is `text`.
    pub(super) fn encode(
        &mut self,
        path: &str,
        encoding: &Encoding,
        text: &str,
    ) -> Result<Vec<u8>, VcsError> {
        let name = match encoding {
            Encoding::Utf(utf, _) => return Ok(utf.encode(text)),
            Encoding::Gits(name) => name,
        };
        let what = format!("write {path} as git does");
        let (apart, top) = self.apart(name).map_err(|e| failed(&what, e))?;
        let id = apart.write_blob(text).or_failed(&what)?.detach();
        let file = by_git::file_of(top, path, id).map_err(|e| failed(&what, e))?;
        // Git writes a file it cannot encode as it stores it, and exits with 0.
        let reads_back = self.decode(path, encoding, &file);
        match reads_back.is_ok_and(|read| read == text) {
            true => Ok(file),
            false => Err(failed(
                what,
                format!("git cannot write it by its working-tree-encoding={name}"),
            )),
        }
    }

    /// The repository of this encoder's own and its checkout, where every file
    /// is in the encoding `name` and git converts nothing else.
    fn apart(&mut self, name: &str) -> Result<(&gix::Repository, &Path), VcsError> {
        const WHAT: &str = "make a repository to convert a file in";
        if self.apart.is_none() {
            let dir = private_dir().or_failed(WHAT)?;
            let made = gix::init(dir.path()).or_failed(WHAT)?;
            self.apart = Some((made, dir));
        }
        let (made, dir) = self.apart.as_ref().expect("it is made above");
        let info = made.git_dir().join("info");
        std::fs::create_dir_all(&info).or_failed(WHAT)?;
        let line = format!("* -text -ident -filter working-tree-encoding={name}\n");
        std::fs::write(info.join("attributes"), line).or_failed(WHAT)?;
        Ok((made, dir.path()))
    }
}

/// A directory only this user reads, for what the user's files hold goes there.
fn private_dir() -> std::io::Result<tempfile::TempDir> {
    let dir = &mut tempfile::Builder::new();
    #[cfg(unix)]
    let dir = dir.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    dir.tempdir_in(std::env::temp_dir())
}

/// Say of the file `path` that it stands as git stores it, where git would
/// write it otherwise: a `jj` command writes it so. It is left as it is, for
/// git may read it as an edit.
pub(super) fn tell_of_a_stored_form(
    git: &gix::Repository,
    converter: &mut Converter<'_>,
    index: &gix::index::File,
    path: &str,
) -> Result<(), VcsError> {
    let top = git.workdir().expect("a checkout has files");
    let Some(entry) = index.entry_by_path_and_stage(BStr::new(path), Stage::Unconflicted) else {
        return Ok(());
    };
    let options = git.stat_options().or_failed("read git's settings")?;
    let as_git_left_it =
        filters::stat_of(&top.join(path)).is_some_and(|now| entry.stat.matches(&now, options));
    if as_git_left_it {
        return Ok(());
    }
    let file = std::fs::read(top.join(path)).or_failed(&format!("read {path}"))?;
    let is_stored_form = file == index::text(git, entry.id)?
        && converter
            .written(path, &file)
            .is_ok_and(|written| written != file);
    if is_stored_form {
        eprintln!("{}", stored_form(top, path));
    }
    Ok(())
}

fn stored_form(top: &Path, path: &str) -> String {
    format!(
        "warning: {}: {path} stands as git stores it, not in its working-tree-encoding: a `jj` \
         command writes it so. rwv leaves it. To have git write it, delete {} and run \
         `git -C {} checkout -- {}`",
        top.display(),
        quoted(&top.join(path)),
        quoted(top),
        quoted(Path::new(path)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_repository_serves_every_file_and_goes_with_its_encoder() {
        let mut encoder = Encoder::default();
        let [first, second] = ["ISO-8859-1", "CP932"].map(|name| {
            let encoding = Encoding::Gits(name.to_owned());
            assert_eq!(encoder.decode("f", &encoding, b"a\n").unwrap(), "a\n");
            encoder.apart.as_ref().unwrap().1.path().to_owned()
        });
        assert_eq!(first, second);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&first).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        drop(encoder);
        assert!(!first.exists());
    }
}
