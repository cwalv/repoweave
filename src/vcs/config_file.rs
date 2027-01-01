//! The settings in one file, read and written as the VCS does.

use super::VcsError;
use crate::plan::Bytes;
use crate::writer::effects::Numbered;
use std::collections::BTreeSet;
use std::path::Path;

pub trait ConfigFile: Sync {
    /// Every value `key` has in `file` itself, in the order they stand, and none
    /// where there is no such file. An error where one stands that no command
    /// writes back.
    fn values(&self, file: &Path, key: &str) -> Result<Vec<Bytes>, VcsError>;

    /// Each key of `section` that `file` itself has.
    fn keys(&self, file: &Path, section: &str) -> Result<BTreeSet<String>, VcsError>;

    /// Have `key` in `file` say `values` and nothing else, and leave the rest of
    /// it as it is. The file has to stand, and be nobody else's: a process
    /// killed in the middle leaves its lock beside it.
    fn set_values(
        &self,
        by: &Numbered,
        file: &Path,
        key: &str,
        values: &[Bytes],
    ) -> Result<(), VcsError>;
}
