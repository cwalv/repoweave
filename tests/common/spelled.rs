//! A path in what rwv said, whichever way rwv spelled it, for both suites: the
//! integration suite has these in `common`, and the library includes this file
//! by path for its unit tests.

use super::path_spelling::{printed_path, wire_path};
use std::path::Path;

/// Whether `said` holds `words`, where a path in either may be spelled with
/// any separator Windows reads. Elsewhere `\` is a character of a name, and
/// this is `said.contains(words)`.
pub fn says(said: &str, words: &str) -> bool {
    let spelled = |text: &str| wire_path(Path::new(text));
    spelled(said).contains(&spelled(words))
}

/// [`says`], for a path alone.
pub fn names_path(said: &str, path: &Path) -> bool {
    says(said, &path.display().to_string())
}

/// [`says`], as a predicate on what an `assert_cmd` run printed.
pub fn saying(words: impl Into<String>) -> impl predicates::Predicate<str> {
    let words = words.into();
    predicates::function::function(move |said: &str| says(said, &words))
}

/// `path` as rwv spells it in prose, for a test that means this spelling and no
/// other. The others are `path_spelling::wire_path` and `command_word`.
pub fn native(path: impl AsRef<Path>) -> String {
    printed_path(path).display().to_string()
}

/// `text` with `word` for `path`, in every spelling rwv gives it: natively, as
/// a command and `--json` spell it, and natively inside a JSON string.
pub fn path_as(text: &str, path: &Path, word: &str) -> String {
    let native = native(path);
    let in_json = serde_json::to_string(&native).expect("a string serializes infallibly");
    let spellings = [in_json.trim_matches('"'), &native, &wire_path(path)].map(regex::escape);
    let any = regex::Regex::new(&spellings.join("|")).expect("escaped text is a pattern");
    any.replace_all(text, regex::NoExpand(word)).into_owned()
}
