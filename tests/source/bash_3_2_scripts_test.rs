//! macOS ships bash 3.2, and the scripts under `scripts/` run there. This
//! refuses the constructs bash 3.2 lacks, so a script that would stop at a
//! syntax or command error on a Mac fails here on a host that has a newer
//! bash.

use std::path::PathBuf;

const BASH_4_CONSTRUCTS: &[&str] = &[
    "mapfile",
    "readarray",
    "declare -A",
    "local -A",
    "typeset -A",
    "coproc",
    "wait -n",
    "&>>",
    "|&",
    ";&",
    ";;&",
    "[[ -v",
    "[ -v",
    ",,}",
    "^^}",
    "EPOCHSECONDS",
    "EPOCHREALTIME",
];

#[test]
fn no_script_uses_a_construct_bash_3_2_lacks() {
    let scripts = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts");
    let mut violations = Vec::new();
    let mut checked = 0;
    for entry in std::fs::read_dir(&scripts).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "sh") {
            continue;
        }
        checked += 1;
        for (n, line) in std::fs::read_to_string(&path).unwrap().lines().enumerate() {
            if line.trim_start().starts_with('#') {
                continue;
            }
            for construct in BASH_4_CONSTRUCTS {
                if line.contains(construct) {
                    violations.push(format!(
                        "{}:{}: `{construct}`",
                        path.file_name().unwrap().to_string_lossy(),
                        n + 1
                    ));
                }
            }
        }
    }
    assert!(checked > 0, "no scripts found under {}", scripts.display());
    assert!(
        violations.is_empty(),
        "constructs bash 3.2 lacks:\n{}",
        violations.join("\n")
    );
}
