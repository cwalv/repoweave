//! Every managed file an integration writes goes through the writer that
//! refuses content its format's reader rejects, so a file rwv cannot read
//! back never replaces the last good one. The one raw write is that
//! writer's own.

use crate::common;

use common::src_scan::production_lines;

const RAW: [&str; 4] = [
    "fs::write(",
    "write_unless_held(",
    "File::create(",
    ".put_text(",
];

#[test]
fn no_integration_writes_a_file_past_the_checked_writer() {
    let lines = production_lines();
    let integration_lines: Vec<_> = lines
        .iter()
        .filter(|l| l.file.starts_with("integrations/"))
        .collect();
    assert!(
        integration_lines
            .iter()
            .any(|l| l.file == "integrations/merge.rs" && l.text.contains("fs::write(")),
        "the checked writer's own raw write is gone from merge.rs, so an empty \
         result below would prove nothing"
    );
    let hits: Vec<String> = integration_lines
        .iter()
        .filter(|l| l.file != "integrations/merge.rs")
        .filter(|l| RAW.iter().any(|raw| l.text.contains(raw)))
        .map(|l| format!("{} {}", l.site(), l.text.trim()))
        .collect();
    assert!(
        hits.is_empty(),
        "write a managed file with merge::write_parseable or merge::write_checked, \
         which refuse content that does not parse. Found: {hits:#?}"
    );
}
