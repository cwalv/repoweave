//! Three texts merged by their lines, as `git merge-file` merges files.

use super::history::output_in;
use super::records::failed;
use super::{Scratch, VcsError};
use std::path::Path;

/// `yours` and `theirs` merged over `base` by lines. Where both changed the same
/// ones `theirs` stand, with what `yours` only added above or below them.
pub(crate) fn merged_by_lines(
    checkout: &Path,
    [base, yours, theirs]: [&str; 3],
) -> Result<String, VcsError> {
    let scratch = Scratch::take(checkout)?;
    let sides = [("yours", yours), ("base", base), ("theirs", theirs)];
    let mut files = Vec::new();
    for (name, text) in sides {
        let file = scratch.path(name);
        let io = |e| VcsError::io(format!("failed to write {file}"), e);
        std::fs::write(&file, text).map_err(io)?;
        files.push(file);
    }
    // No line of a text is as long as a marker.
    let lines = sides.iter().flat_map(|(_, text)| text.lines());
    let long = 1 + lines.map(str::len).max().unwrap_or_default();
    let marker_size = format!("--marker-size={long}");
    let mut args = vec!["merge-file", "-p", "--diff3", &marker_size];
    args.extend(files.iter().map(String::as_str));
    let out = output_in(checkout, &args, &[])?;
    // It ends with how many places are left to a person, and above that with an error.
    if !matches!(out.status.code(), Some(0..=127)) {
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        return Err(failed(&args, checkout, stderr));
    }
    let marks = ["<", "|", "=", ">"].map(|mark| mark.repeat(long));
    let (mut merged, mut place) = (String::new(), Vec::<String>::new());
    for line in String::from_utf8_lossy(&out.stdout).split_inclusive('\n') {
        match marks.iter().position(|mark| line.starts_with(mark)) {
            Some(3) => {
                if let [yours, base, theirs] = &std::mem::take(&mut place)[..] {
                    merged += &settled([base, yours, theirs]);
                }
            }
            Some(_) => place.push(String::new()),
            None => place.last_mut().unwrap_or(&mut merged).push_str(line),
        }
    }
    Ok(merged)
}

fn settled([base, yours, theirs]: [&str; 3]) -> String {
    match (yours.strip_prefix(base), yours.strip_suffix(base)) {
        (Some(below), _) => format!("{theirs}{below}"),
        (_, Some(above)) => format!("{above}{theirs}"),
        _ => theirs.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merged(texts: [&str; 3]) -> String {
        let tmp = crate::tempdir().unwrap();
        let mut init = crate::git::git_command_in_test();
        init.args(["init", "-q"]).current_dir(tmp.path());
        assert!(init.status().unwrap().success());
        merged_by_lines(tmp.path(), texts).unwrap()
    }

    #[test]
    fn what_both_added_at_one_place_stands_whole_with_its_comment_theirs_first() {
        let base = "a\nb\n";
        let added = |name: &str| format!("\n# {name}\n[{name}]\nenabled = false\n");
        let [yours, theirs] = ["mine", "main"].map(|name| base.to_owned() + &added(name));
        let both = format!("{base}{}{}", added("main"), added("mine"));
        assert_eq!(merged([base, &yours, &theirs]), both);
    }

    #[test]
    fn a_line_both_changed_is_theirs_with_what_yours_added_above_or_below_it() {
        let base = "a\nb\n";
        for (yours, is) in [
            ("a\nmine\n", "a\nmain\n"),
            ("a\nb\nc\n", "a\nmain\nc\n"),
            ("a\nc\nb\n", "a\nc\nmain\n"),
        ] {
            assert_eq!(merged([base, yours, "a\nmain\n"]), is);
        }
        assert_eq!(merged([base, "a\nb\nc\n", "z\nb\n"]), "z\nb\nc\n");
    }

    #[test]
    fn a_line_that_looks_like_a_marker_is_a_line() {
        let line = "=".repeat(80);
        let [yours, theirs] = ["mine", "main"].map(|name| format!("{name}\n{line}\n"));
        assert_eq!(merged(["a\n", &yours, &theirs]), theirs);
    }
}
