//! What an error of the disk means, where the systems give different ones for the
//! same thing. That a folder stands at a path is told by none of them: a read of one
//! fails on Windows as one of a closed file does, so whoever asks that asks the path.

use std::io::{Error, ErrorKind};

/// Nothing stands at the path asked for. Below a file Unix says so by
/// `NotADirectory`, and Windows by `NotFound`.
pub(crate) fn nothing_there(e: &Error) -> bool {
    matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_stands_below_a_file_nor_where_nothing_is_and_a_folder_does() {
        let dir = crate::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        for at in [
            dir.path().join("none"),
            dir.path().join("none/in"),
            file.join("in"),
        ] {
            for e in [
                at.symlink_metadata().unwrap_err(),
                std::fs::read(&at).unwrap_err(),
                std::fs::read_dir(&at).unwrap_err(),
            ] {
                assert!(nothing_there(&e), "{}: {e:?}", at.display());
            }
        }
        let listed = std::fs::read_dir(&file).unwrap_err();
        assert!(nothing_there(&listed), "{listed:?}");
        let read = std::fs::read(dir.path()).unwrap_err();
        assert!(!nothing_there(&read), "{read:?}");
    }
}
