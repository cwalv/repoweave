//! A folder aside for what a verb brings before its plan: beside the place that
//! the plan puts it in, on the same disk, and out of git's sight.

use crate::views::Views;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// To work in until the plan takes what is in it. What it didn't take goes with
/// this.
pub(crate) struct Brought {
    _aside: tempfile::TempDir,
    at: PathBuf,
    views: Views,
}

impl Brought {
    /// In the nearest folder above `place` that there is.
    pub(crate) fn beside(place: &Path) -> std::io::Result<Self> {
        let above = place.ancestors().skip(1).find(|above| above.is_dir());
        let above = above.unwrap_or(Path::new("."));
        let aside = tempfile::Builder::new()
            .prefix(".rwv-brought-")
            .tempdir_in(above)?;
        std::fs::write(aside.path().join(".gitignore"), "/*\n")?;
        let at = aside
            .path()
            .join(place.file_name().unwrap_or(OsStr::new("new")));
        Ok(Self {
            _aside: aside,
            at,
            views: Views::new(),
        })
    }

    /// Where it is to be brought, and nothing stands until then.
    pub(crate) fn at(&self) -> &Path {
        &self.at
    }

    /// What is known of it once it is there: nobody else changes it.
    pub(crate) fn views(&self) -> &Views {
        &self.views
    }

    /// Whether no plan has taken it yet.
    pub(crate) fn waits(&self) -> bool {
        self.at.exists()
    }
}
