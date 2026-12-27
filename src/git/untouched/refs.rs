//! Where single refs stand, and what rwv's log of finished changes has.

use super::{every_ref, failed, is_reftable, metadata_of, output, run, VcsError};
use crate::vcs::CommitId;
use std::path::Path;

/// What the ref `name` names itself, `None` where there is no such ref.
pub(in crate::git) fn stands(store: &Path, name: &str) -> Result<Option<CommitId>, VcsError> {
    if !name.starts_with("refs/") {
        return Err(VcsError::unreadable(store, format!("{name} is no ref")));
    }
    let args = [
        "for-each-ref",
        "--format=%(refname)%00%(objectname)%00%(symref)",
        name,
    ];
    let listed = every_ref(&args, store)?;
    let listed = String::from_utf8_lossy(&listed);
    for line in listed.lines() {
        let mut fields = line.split('\0');
        let (Some(listed), Some(id), Some(leads_to)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return Err(failed(&args, store, line));
        };
        if listed != name {
            continue;
        }
        if !leads_to.is_empty() {
            let why = format!("{name} is another name for {leads_to}");
            return Err(VcsError::unreadable(store, why));
        }
        let id = CommitId::parse(id).map_err(|e| failed(&args, store, &format!("{e:#}")))?;
        return Ok(Some(id));
    }
    if is_reftable(store) {
        return Ok(None);
    }
    // Git lists what it may not open as if nothing were there.
    match metadata_of(&store.join(name))? {
        Some(meta) if !meta.is_dir() => {
            let why = format!("{name} stands there and git doesn't list it");
            Err(VcsError::unreadable(store, why))
        }
        _ => Ok(None),
    }
}

pub(in crate::git) fn has_all_of(
    store: &Path,
    earlier: &CommitId,
    later: &CommitId,
) -> Result<bool, VcsError> {
    let args = [
        "merge-base",
        "--is-ancestor",
        earlier.as_str(),
        later.as_str(),
    ];
    let out = output(&args, store, &[])?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(failed(&args, store, &String::from_utf8_lossy(&out.stderr))),
    }
}

/// The message of each commit in the log of `name`, the newest first.
pub(in crate::git) fn logged_messages(store: &Path, name: &str) -> Result<Vec<String>, VcsError> {
    if stands(store, name)?.is_none() {
        return Ok(Vec::new());
    }
    let args = [
        "-c",
        "i18n.logOutputEncoding=UTF-8",
        "log",
        "--walk-reflogs",
        "--no-show-signature",
        "--format=%B%x00",
        name,
        "--",
    ];
    let out = run(&args, store, &[], |printed| {
        let mut text = Vec::new();
        printed.read_to_end(&mut text).map(|_| text)
    })?;
    if !out.status.success() {
        return Err(failed(&args, store, &String::from_utf8_lossy(&out.stderr)));
    }
    let printed = String::from_utf8_lossy(&out.printed).into_owned();
    let messages = printed.split('\0').map(|message| message.trim().to_owned());
    Ok(messages.filter(|message| !message.is_empty()).collect())
}

/// Those of `ids` that `store` has, each with the word git has for its kind.
pub(in crate::git) fn kinds(
    store: &Path,
    ids: &[&CommitId],
) -> Result<Vec<(CommitId, Option<String>)>, VcsError> {
    let args = ["cat-file", "--batch-check=%(objecttype)"];
    let input: String = ids.iter().map(|id| format!("{id}\n")).collect();
    let out = output(&args, store, input.as_bytes())?;
    let printed = String::from_utf8_lossy(&out.printed);
    let lines: Vec<&str> = printed.lines().collect();
    if !out.status.success() || lines.len() != ids.len() {
        return Err(failed(&args, store, &String::from_utf8_lossy(&out.stderr)));
    }
    let kind = |line: &str| (!line.ends_with(" missing")).then(|| line.to_owned());
    let found = ids.iter().zip(lines);
    Ok(found
        .map(|(id, line)| ((*id).clone(), kind(line)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::writer::on_disk::sample::{git, Weave};

    /// Each a state of its own: a change made from "none there" writes a ref,
    /// and one made from "couldn't be read" writes nothing.
    #[test]
    fn no_such_ref_is_an_answer_and_what_cannot_be_read_is_an_error() {
        for storage in crate::git::ref_storages() {
            let dir = crate::tempdir().unwrap();
            let weave = Weave::make(&dir.path().join("weave"), storage);
            let at = weave.dir.join("a");
            let store = weave.store("a").0;
            let one = weave.commit("a", "one");
            assert_eq!(stands(&store, "refs/heads/moves").unwrap(), Some(one));
            assert_eq!(stands(&store, "refs/heads/nowhere").unwrap(), None);
            assert_eq!(stands(&store, "refs/heads").unwrap(), None);

            git(
                &at,
                &["symbolic-ref", "refs/heads/alias", "refs/heads/moves"],
            );
            let why = stands(&store, "refs/heads/alias").unwrap_err().to_string();
            assert!(why.contains("another name"), "{why}");
            assert!(stands(&store, "HEAD").is_err());
            assert!(stands(&weave.dir.join("no-clone"), "refs/heads/moves").is_err());
        }
    }

    #[test]
    fn a_tag_stands_at_itself_and_not_at_what_it_tags() {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        let tag = git(&weave.dir.join("a"), &["rev-parse", "refs/tags/tag"]);
        assert_ne!(tag, weave.commit("a", "one").as_str());
        let stands = stands(&weave.store("a").0, "refs/tags/tag").unwrap();
        assert_eq!(stands.unwrap().as_str(), tag);
    }

    #[test]
    fn a_ref_whose_file_says_nothing_git_knows_is_not_taken_for_none() {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        let store = weave.store("a").0;
        std::fs::write(store.join("refs/heads/broken"), "nonsense\n").unwrap();
        assert!(stands(&store, "refs/heads/broken").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_ref_in_a_folder_that_does_not_open_is_not_taken_for_none() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        let store = weave.store("a").0;
        git(
            &weave.dir.join("a"),
            &["update-ref", "refs/heads/in/it", "refs/x/one"],
        );
        let folder = store.join("refs/heads/in");
        for mode in [0o000, 0o300] {
            let shut = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(&folder, shut).unwrap();
            let opens = std::fs::read_dir(&folder).is_ok();
            let read = stands(&store, "refs/heads/in/it");
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(opens || read.is_err(), "{mode:o}: {read:?}");
        }
    }
}
