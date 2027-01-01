//! What `.gitattributes` says of paths in a checkout.

use super::{nul_terminated_fields, GitVcs, VcsError};
use std::collections::HashMap;
use std::path::Path;

/// Those of `paths` that `.gitattributes` gives a filter, each with its name.
pub(crate) fn filters(
    checkout: &Path,
    paths: &[String],
) -> Result<HashMap<String, String>, VcsError> {
    let mut filters = attribute("filter", checkout, paths)?;
    filters.retain(|_, filter| !matches!(filter.as_str(), "set" | "unset"));
    Ok(filters)
}

/// Those of `paths` for which `.gitattributes` says something of `name`.
pub(super) fn attribute(
    name: &str,
    checkout: &Path,
    paths: &[String],
) -> Result<HashMap<String, String>, VcsError> {
    if paths.is_empty() {
        return Ok(HashMap::new());
    }
    let mut args = vec!["check-attr", "-z", name, "--"];
    args.extend(paths.iter().map(String::as_str));
    let said = nul_terminated_fields(&GitVcs::run(&args, checkout)?);
    let said = said.chunks_exact(3);
    Ok(said
        .filter(|path| path[2] != "unspecified")
        .map(|path| (path[0].clone(), path[2].clone()))
        .collect())
}
