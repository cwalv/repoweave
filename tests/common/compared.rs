//! What a removal of a workweave answers, beside what `judge` says of the same
//! removal: every difference a test meets is one [`ALLOWED`] names, or [`RACED`]
//! tells of its test, and every one [`ALLOWED`] names is met by the test it
//! names.

use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const VARIABLE: &str = "RWV_TEST_COMPARE";

/// Where set, what every test compared is left in this folder as well.
pub const INTO: &str = "RWV_COMPARED_INTO";

/// One way in which `judge` answers otherwise than the verb does.
#[derive(Debug)]
pub struct Difference {
    pub of: &'static str,
    pub what: &'static str,
    /// Why `judge` is right.
    pub because: &'static str,
    /// The tests that meet it, by module and name.
    pub met_by: &'static [&'static str],
}

/// Met in any test.
pub const ALLOWED: &[Difference] = &[];

/// The tests that let another run change the weave between the reading of one
/// removal and its end, and what that looks like. Which of it is met is a
/// matter of time.
pub const RACED: Raced = (&[], &[]);

pub type Raced = (
    &'static [&'static str],
    &'static [(&'static str, &'static str)],
);

pub fn file_in(root: &Path) -> PathBuf {
    root.join("compared")
}

/// What is wrong with the lines `text`, those of one sandbox of `test`. `met`
/// gains the differences they tell.
pub fn faults(
    text: &str,
    test: &str,
    met: &mut BTreeSet<(String, String)>,
    (allowed, raced): (&[Difference], Raced),
) -> Vec<String> {
    let mut faults = Vec::new();
    let mut count = std::collections::BTreeMap::<String, usize>::new();
    for line in text.lines() {
        let event: Value = serde_json::from_str(line).expect("each line is JSON");
        let name = event["event"].as_str().expect("each names its event");
        *count.entry(name.to_owned()).or_default() += 1;
        if let (Some(why), Some(false)) = (event["unplanned"].as_str(), event["refused"].as_bool())
        {
            faults.push(format!("a removal had no list of changes: {why}"));
        }
        for at in event["touched"].as_array().into_iter().flatten() {
            faults.push(format!("reading what it is judged by wrote {at}"));
        }
        for found in event["differences"].as_array().into_iter().flatten() {
            let told = |key: &str| found[key].as_str().unwrap_or_default().to_owned();
            let (of, what) = (told("of"), told("what"));
            let is_it = |known: &&Difference| known.of == of && known.what == what;
            let is_named = allowed.iter().any(|known| is_it(&known))
                || raced.0.contains(&test) && raced.1.contains(&(of.as_str(), what.as_str()));
            if !is_named {
                let (thing, verdict) = (told("thing"), told("verdict"));
                faults.push(format!(
                    "a difference nobody named: {of}: {what}\n  {thing}\n  judge: {verdict}\n  \
                     the verb: {}",
                    event["why"].as_str().unwrap_or("went through")
                ));
            }
            met.insert((of, what));
        }
    }
    let count = |name: &str| count.get(name).copied().unwrap_or_default();
    if count("removes") > count("begins") {
        faults.push(format!(
            "{} workweaves were to be removed and {} removals compared",
            count("removes"),
            count("begins")
        ));
    }
    if count("compared") != count("ended") {
        faults.push(format!(
            "{} removals ended and {} say how they compare",
            count("ended"),
            count("compared")
        ));
    }
    for known in allowed.iter().filter(|known| known.met_by.contains(&test)) {
        if !met.contains(&(known.of.to_owned(), known.what.to_owned())) {
            faults.push(format!(
                "a line out of date: this test no longer meets \"{}: {}\"",
                known.of, known.what
            ));
        }
    }
    faults
}

/// Judge what the removals of one sandbox left there, when its test is done.
pub fn check(root: &Path) {
    static MET: Mutex<BTreeSet<(String, String)>> = Mutex::new(BTreeSet::new());
    let thread = std::thread::current();
    let test = thread.name().unwrap_or("test");
    let text = std::fs::read_to_string(file_in(root)).unwrap_or_default();
    if let Some(into) = std::env::var_os(INTO).filter(|_| !text.is_empty()) {
        let name = root.file_name().unwrap().to_string_lossy();
        let name = format!("{}.{name}", test.replace("::", "."));
        std::fs::write(PathBuf::from(into).join(name), &text).unwrap();
    }
    let faults = faults(&text, test, &mut MET.lock().unwrap(), (ALLOWED, RACED));
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}
