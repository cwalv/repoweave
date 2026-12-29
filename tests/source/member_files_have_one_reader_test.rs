//! An integration reads a member's files through
//! `IntegrationContext::member_files`, so that a plan knows which of them it
//! went by. That takes a path from the weave's root, and the way around it is to
//! join one to the root: here no integration does, but for a tool's lock, which
//! is the root's own.

use crate::common;
use common::src_scan::production_lines;
use std::collections::BTreeMap;

const OF_THE_ROOT: [&str; 2] = ["\"Cargo.lock\"", "run.lock"];

#[test]
fn no_integration_joins_a_members_path_to_the_weaves_root() {
    let mut texts: BTreeMap<String, String> = BTreeMap::new();
    let lines = production_lines().into_iter();
    for line in lines.filter(|line| line.file.starts_with("integrations/")) {
        let code: String = line.text.split_whitespace().collect();
        texts.entry(line.file).or_default().push_str(&code);
    }

    let mut of_the_root = 0;
    let mut found = Vec::new();
    for (file, text) in &texts {
        for spelled in ["workspace_root().join(", "workspace_root.join("] {
            for joined in text.split(spelled).skip(1) {
                match OF_THE_ROOT.iter().any(|own| joined.starts_with(own)) {
                    true => of_the_root += 1,
                    false => found.push(format!("{file}: {:.60}", joined)),
                }
            }
        }
    }

    assert!(
        of_the_root > 0,
        "the scan no longer finds how a root is joined"
    );
    let readers = texts
        .values()
        .filter(|text| text.contains("member_files()"));
    assert!(
        readers.count() > 1,
        "the scan no longer finds the one reader"
    );
    assert!(
        found.is_empty(),
        "read these by `member_files()`: {found:#?}"
    );
}
