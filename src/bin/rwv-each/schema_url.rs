//! The schema URL `rwv each --json` output names. Spelled out here because
//! this plugin cannot reach the library's `schema_url!`; generate-explain
//! holds the two spellings to one template.

pub const EACH_SCHEMA_URL: &str = concat!(
    "https://raw.githubusercontent.com/cwalv/repoweave/v",
    env!("CARGO_PKG_VERSION"),
    "/docs/reference/schemas/each.json"
);
