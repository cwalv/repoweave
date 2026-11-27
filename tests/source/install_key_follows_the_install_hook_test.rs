//! The framework's `install` key is taken only by an integration that runs an
//! install hook: every built-in integration defining `activate_hook` declares
//! `has_install_hook`, and no other does.

use std::path::Path;

#[test]
fn every_integration_with_an_install_hook_declares_it_and_no_other_does() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/integrations");
    let mut hooked = Vec::new();
    let mut declared = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if text.contains("fn activate_hook(") {
            hooked.push(name.clone());
        }
        if text.contains("fn has_install_hook(") {
            declared.push(name);
        }
    }
    hooked.sort();
    declared.sort();
    assert!(!hooked.is_empty(), "the scan found no install hook at all");
    assert_eq!(declared, hooked);
}
