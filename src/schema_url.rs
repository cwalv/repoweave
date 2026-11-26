//! The `docs/reference/schemas/<verb>.json` raw-GitHub URL template every
//! `--json`-capable verb's schema URL const is built from: the file at this
//! release's own tag, which never moves once the release is out.

/// Expands to the `&'static str` URL for `docs/reference/schemas/<verb>.json`
/// at the `v<version>` tag of this crate's version.
macro_rules! schema_url {
    ($verb:literal) => {
        concat!(
            "https://raw.githubusercontent.com/cwalv/repoweave/v",
            env!("CARGO_PKG_VERSION"),
            "/docs/reference/schemas/",
            $verb,
            ".json"
        )
    };
}
pub(crate) use schema_url;
