//! Where single refs stand, and what rwv's log of finished changes has.

use super::{
    answered, entries_of, every_ref, failed, is_absent, is_reftable, metadata_of, output,
    printed_path, read_failed, recorded_dir, text_of, work_tree_set, VcsError,
};
use crate::path_spelling::CanonicalPath;
use crate::vcs::CommitId;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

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
        return every_table_opens(store).map(|()| None);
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

/// The folder a person's own git moves the refs of `store` from. A hook that a
/// relative `core.hooksPath` leads to is looked for from there, and git run
/// inside the store would ask none: the store's own checkout where it has one,
/// though its files be gone, else the first linked to it, else the store.
pub(in crate::git) fn where_a_person_types(store: &Path) -> Result<PathBuf, VcsError> {
    let own = match store.file_name() == Some(OsStr::new(".git")) {
        true => store.parent().map(Path::to_path_buf),
        false => work_tree_set(store)?.filter(|dir| leads_to(dir, store)),
    };
    let mut linked = entries_of(&store.join("worktrees"))?
        .into_iter()
        .map(|entry| entry.path())
        .filter_map(|record| Some((recorded_dir(&record).ok()?, record)))
        .filter(|(dir, record)| leads_to(dir, record));
    // Git writes an index with the first files it puts there.
    let own_is_used = metadata_of(&store.join("index"))?.is_some();
    Ok(match (own, linked.next()) {
        (Some(own), None) => own,
        (Some(own), Some(_)) if own_is_used => own,
        (_, Some((linked, _))) => linked,
        (None, None) => store.to_path_buf(),
    })
}

/// Whether git run in `dir` works on `git_dir`, and on no other.
fn leads_to(dir: &Path, git_dir: &Path) -> bool {
    let link = text_of(&dir.join(".git")).ok().flatten();
    let named = link
        .as_deref()
        .and_then(|link| link.strip_prefix("gitdir:"));
    named.is_some_and(|named| {
        let named = dir.join(printed_path(named.trim()));
        CanonicalPath::of(&named) == CanonicalPath::of(git_dir)
    })
}

/// Git answers as if there were no refs and no logs where it can't open the
/// tables that hold them. One that is gone was merged into another meanwhile.
fn every_table_opens(store: &Path) -> Result<(), VcsError> {
    let tables = store.join("reftable");
    let list = tables.join("tables.list");
    let names = std::fs::read_to_string(&list).map_err(read_failed(&list))?;
    for table in names.lines().map(|name| tables.join(name)) {
        match std::fs::File::open(&table) {
            Err(e) if !is_absent(&e) => return Err(read_failed(&table)(e)),
            _ => {}
        }
    }
    Ok(())
}

/// The refs below `namespace` that stand on `commit`, by their names in it.
pub(in crate::git) fn names_on(
    store: &Path,
    namespace: &str,
    commit: &CommitId,
) -> Result<Vec<String>, VcsError> {
    let on = format!("--points-at={commit}");
    let listed = every_ref(
        &["for-each-ref", "--format=%(refname)", &on, namespace],
        store,
    )?;
    let listed = String::from_utf8_lossy(&listed);
    let names = listed
        .lines()
        .filter_map(|line| line.strip_prefix(namespace));
    Ok(names.map(str::to_owned).collect())
}

/// The lines of the log of `name`, which stands, the newest first, each as
/// `format` has it. Git leaves out those whose object is lost or no commit,
/// and shows a log it can't open as if there were none.
fn walked(store: &Path, name: &str, format: &str) -> Result<Vec<String>, VcsError> {
    let log = store.join("logs").join(name);
    if is_reftable(store) {
        every_table_opens(store)?;
    } else if metadata_of(&log)?.is_some_and(|meta| !meta.is_dir()) {
        std::fs::File::open(&log).map_err(read_failed(&log))?;
    }
    let format = format!("--format={format}%x00");
    let args = [
        "-c",
        "i18n.logOutputEncoding=UTF-8",
        "log",
        "--walk-reflogs",
        "--no-show-signature",
        &format,
        name,
        "--",
    ];
    let printed = answered(&args, store)?;
    let printed = String::from_utf8_lossy(&printed);
    let lines = printed.split('\0').map(|line| line.trim().to_owned());
    Ok(lines.filter(|line| !line.is_empty()).collect())
}

/// Where the newest line in the log of `name` whose reason has `run` in it
/// leads, and how many lines came after it.
pub(in crate::git) fn newest_line_of(
    store: &Path,
    name: &str,
    run: &str,
) -> Result<Option<(CommitId, usize)>, VcsError> {
    let lines = walked(store, name, "%H %gs")?;
    let of_it = lines.iter().enumerate().find_map(|(after, line)| {
        let (led_to, reason) = line.split_once(' ')?;
        reason.contains(run).then_some((led_to, after))
    });
    let Some((led_to, after)) = of_it else {
        return Ok(None);
    };
    let led_to = CommitId::parse(led_to)
        .map_err(|e| VcsError::unreadable(store, format!("the log of {name}: {e:#}")))?;
    Ok(Some((led_to, after)))
}

/// The message of each commit in the log of `name`, the newest first.
pub(in crate::git) fn logged_messages(store: &Path, name: &str) -> Result<Vec<String>, VcsError> {
    match stands(store, name)? {
        Some(_) => walked(store, name, "%B"),
        None => Ok(Vec::new()),
    }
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

    /// Git lets both pass for "there is none".
    #[cfg(unix)]
    #[test]
    fn tables_and_logs_that_do_not_open_are_not_taken_for_none() {
        use std::os::unix::fs::PermissionsExt;
        for storage in crate::git::ref_storages() {
            let dir = crate::tempdir().unwrap();
            let weave = Weave::make(&dir.path().join("weave"), storage);
            let store = weave.store("a").0;
            let update = [
                "update-ref",
                "--create-reflog",
                "-m",
                "why",
                "refs/heads/moves",
            ];
            git(
                &weave.dir.join("a"),
                &[&update[..], &["refs/x/two"]].concat(),
            );
            let asks = || newest_line_of(&store, "refs/heads/moves", "why");
            assert_eq!(asks().unwrap(), Some((weave.commit("a", "two"), 0)));
            assert_eq!(
                newest_line_of(&store, "refs/heads/moves", "else").unwrap(),
                None
            );
            assert_eq!(newest_line_of(&store, "refs/x/one", "why").unwrap(), None);
            let closed = match is_reftable(&store) {
                true => crate::writer::on_disk::sample::below(&store.join("reftable")),
                false => vec![store.join("logs/refs/heads/moves")],
            };
            assert!(!closed.is_empty());
            for file in closed {
                let mode = std::fs::metadata(&file).unwrap().permissions();
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
                let opens = std::fs::File::open(&file).is_ok();
                let read = (asks(), stands(&store, "refs/heads/nowhere"));
                std::fs::set_permissions(&file, mode).unwrap();
                assert!(opens || read.0.is_err(), "{}: {read:?}", file.display());
                assert!(opens || !is_reftable(&store) || read.1.is_err(), "{read:?}");
            }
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
