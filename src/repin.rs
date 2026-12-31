//! The record a commit carries of each member a verb re-pinned by name: one
//! `Rwv-Repin` annotation per member whose pin the commit moves, naming the
//! member, its old pin, its new pin and the verb.

use crate::manifest::{LockFile, RepoPath};
use crate::vcs::{Annotation, CommitId, CommitInfo, Range, ResolvedRevisionId, Vcs, VcsError};
use crate::whose::pins::Whose;
use std::collections::BTreeMap;
use std::path::Path;

pub(crate) const KEY: &str = "Rwv-Repin";

/// The verb a record of `rwv member pin` names where a person decided: the pin
/// is to stay there whatever is checked out.
pub(crate) const MEMBER_PIN: &str = "member pin";

/// Where it pinned what was checked out, and the pin goes on with the checkout.
pub(crate) const MEMBER_PIN_HEAD: &str = "member pin HEAD";

/// What stands in a verb's place where nobody could say who set the pin.
pub(crate) const NOBODY_CAN_SAY: &str = "unknown";

const NO_PIN: &str = "none";

/// What the commit of a lock says of the members whose pins it moves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Naming {
    /// Nothing: a relock, a merge, a first pin.
    Unnamed,
    /// Of each of these the verb that named it, or a word in its place.
    Each(BTreeMap<RepoPath, &'static str>),
}

impl Naming {
    pub(crate) fn by_name(verb: &'static str, members: impl IntoIterator<Item = RepoPath>) -> Self {
        Self::Unnamed.and_by_name(verb, members)
    }

    /// Whose the pins are that were there before the verb, where not rwv's.
    pub(crate) fn of_those_left(whose: &BTreeMap<RepoPath, Whose>) -> Self {
        let word = |whose: &Whose| match whose {
            Whose::Rwvs => None,
            Whose::Persons => Some(MEMBER_PIN),
            Whose::NobodyCanSay(_) => Some(NOBODY_CAN_SAY),
        };
        let left = whose.iter();
        let left = left.filter_map(|(member, whose)| Some((member.clone(), word(whose)?)));
        Self::Each(left.collect())
    }

    /// What a copied commit says of the pins a person set, or of which nobody
    /// can say who did: they are no more rwv's in the copy.
    pub(crate) fn of_a_copy(annotations: &[Annotation]) -> Self {
        let repins = annotations.iter().filter(|a| a.key == KEY);
        let repins = repins.filter_map(|a| Repin::parse(&a.value));
        let each = repins.filter_map(|repin| {
            let mut words = [MEMBER_PIN, NOBODY_CAN_SAY].into_iter();
            Some((repin.member, words.find(|word| *word == repin.verb)?))
        });
        Self::Each(each.collect())
    }

    /// `verb` names `members` too, but for those something is said of already.
    pub(crate) fn and_by_name(
        self,
        verb: &'static str,
        members: impl IntoIterator<Item = RepoPath>,
    ) -> Self {
        let mut each = match self {
            Self::Unnamed => BTreeMap::new(),
            Self::Each(each) => each,
        };
        for member in members {
            each.entry(member).or_insert(verb);
        }
        Self::Each(each)
    }

    pub(crate) fn names(&self, member: &RepoPath) -> bool {
        matches!(self, Self::Each(each) if each.contains_key(member))
    }
}

/// One member's pin moved by name, as a commit records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Repin {
    pub(crate) member: RepoPath,
    pub(crate) from: Option<CommitId>,
    pub(crate) to: CommitId,
    pub(crate) verb: String,
}

impl Repin {
    /// Whether it says that somebody named the member.
    pub(crate) fn is_by_name(&self) -> bool {
        self.verb != NOBODY_CAN_SAY
    }

    /// `"<member>" <old> <new> <verb>`: the member a JSON string, so any
    /// path reads back whole; each pin a full commit id, the old one `none`
    /// where there was none; the verb the rest of the line.
    fn value(&self) -> String {
        format!(
            "{} {} {} {}",
            serde_json::Value::String(self.member.as_str().to_owned()),
            self.from.as_ref().map_or(NO_PIN, CommitId::as_str),
            self.to.as_str(),
            self.verb
        )
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        let mut quoted = serde_json::Deserializer::from_str(value).into_iter::<String>();
        let member = RepoPath::new(quoted.next()?.ok()?).ok()?;
        let rest = value[quoted.byte_offset()..].strip_prefix(' ')?;
        let mut fields = rest.splitn(3, ' ');
        let from = match fields.next()? {
            NO_PIN => None,
            id => Some(CommitId::parse(id).ok()?),
        };
        let to = CommitId::parse(fields.next()?).ok()?;
        let verb = fields.next()?.trim();
        if verb.is_empty() {
            return None;
        }
        Some(Self {
            member,
            from,
            to,
            verb: verb.to_owned(),
        })
    }

    pub(crate) fn annotation(&self) -> Annotation {
        Annotation {
            key: KEY.into(),
            value: self.value(),
        }
    }
}

pub(crate) fn pins_of(lock: Option<&LockFile>) -> BTreeMap<RepoPath, CommitId> {
    lock.into_iter()
        .flat_map(LockFile::iter_entries)
        .map(|(path, entry)| (path.clone(), entry.version.clone()))
        .collect()
}

fn lock_at(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    at: &ResolvedRevisionId,
) -> Option<LockFile> {
    let text = views
        .store_handle(vcs, dir)
        .ok()?
        .history()
        .text(at.id(), LockFile::FILE_NAME)
        .ok()??;
    LockFile::from_json_str(&text).ok()
}

/// The re-pins `naming` makes, from the pins `parent`'s lock holds to those
/// `lock` holds.
fn repins(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    parent: Option<ResolvedRevisionId>,
    lock: &LockFile,
    naming: &Naming,
) -> Vec<Annotation> {
    if matches!(naming, Naming::Unnamed) {
        return Vec::new();
    }
    let before = parent.and_then(|parent| lock_at(vcs, views, dir, &parent));
    repins_between(before.as_ref(), lock, naming)
}

/// The re-pins `naming` makes, from the pins of `before` to those of `lock`.
pub(crate) fn repins_between(
    before: Option<&LockFile>,
    lock: &LockFile,
    naming: &Naming,
) -> Vec<Annotation> {
    let Naming::Each(each) = naming else {
        return Vec::new();
    };
    let before = pins_of(before);
    let after = pins_of(Some(lock));
    each.iter()
        .filter_map(|(member, verb)| {
            let to = after.get(member)?;
            let from = before.get(member);
            (from != Some(to)).then(|| {
                Repin {
                    member: member.clone(),
                    from: from.cloned(),
                    to: to.clone(),
                    verb: (*verb).to_owned(),
                }
                .annotation()
            })
        })
        .collect()
}

/// Commit `paths` of the project repo at `dir`, whose `rwv.lock` stages
/// `lock`, recording each pin of a member `naming` names that moves from the
/// one `HEAD`'s lock holds. Refused while an operation is in flight there.
pub(crate) fn commit(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    paths: &[&str],
    message: &str,
    lock: Option<&LockFile>,
    naming: &Naming,
) -> anyhow::Result<bool> {
    crate::commit_guard::refuse_commit_mid_operation(vcs, views, dir.display(), dir, None)?;
    let recorded = lock_notes(vcs, views, dir, lock, naming, Vec::new());
    let key = views.step_key(dir);
    views.finish_interrupted(vcs, dir, key.as_ref())?;
    views.wrote_files(dir);
    let changed = views
        .checkout(vcs, dir)?
        .edits
        .iter()
        .any(|edit| edit.next_commit && paths.contains(&edit.path.as_str()));
    if !changed {
        return Ok(false);
    }
    views.commit(
        vcs,
        dir,
        crate::vcs::CommitWhat::Paths(paths.iter().map(|p| (*p).to_owned()).collect()),
        message,
        &recorded,
        key.as_ref(),
    )?;
    Ok(true)
}

/// Commit `committed` as the content of `file` in the project repo at `dir`,
/// after `write_working` has written the working file: a commit hook that reads
/// the working tree sees what the commit migrates. A refusal, or any failure
/// after the working file is written, takes the file back as it was and the
/// next-commit version back as it stood before.
pub(crate) fn commit_after_writing(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    file: &Path,
    committed: &[u8],
    message: &str,
    write_working: &mut dyn FnMut() -> anyhow::Result<()>,
) -> anyhow::Result<bool> {
    use anyhow::Context;
    let target = dir.join(file);
    let original = std::fs::read(&target).ok();
    let name = file.to_string_lossy().into_owned();
    let recorded = views
        .handle(vcs, dir)?
        .next_commit_version(&name)
        .with_context(|| format!("failed to read what {name} is marked for the next commit"))?;
    let outcome = (|| {
        write_working()?;
        views.wrote_files(dir);
        views
            .stage(
                vcs,
                dir,
                crate::vcs::Staging::Content {
                    path: file,
                    bytes: committed,
                },
            )
            .with_context(|| {
                format!("failed to mark {name} for the commit in {}", dir.display())
            })?;
        commit(
            vcs,
            views,
            dir,
            &[name.as_str()],
            message,
            None,
            &Naming::Unnamed,
        )
        .with_context(|| format!("failed to commit in {}", dir.display()))
    })();
    let Err(failure) = outcome else {
        return outcome;
    };
    let unstaged = match &recorded {
        Some(text) => views.stage(
            vcs,
            dir,
            crate::vcs::Staging::Content {
                path: file,
                bytes: text.as_bytes(),
            },
        ),
        None => views.stage(vcs, dir, crate::vcs::Staging::Untrack(&[name.as_str()])),
    };
    let restored = match &original {
        Some(bytes) => crate::durable_file::replace(&target, bytes),
        None => std::fs::remove_file(&target)
            .or_else(|e| match e.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(e),
            })
            .map_err(anyhow::Error::from),
    };
    views.wrote_files(dir);
    let mut failure = failure;
    if let Err(e) = unstaged {
        failure = failure.context(format!("{name} is left marked for the commit ({e:#})"));
    }
    if let Err(e) = restored {
        failure = failure.context(format!("{name} could not be put back as it was ({e:#})"));
    }
    Err(failure)
}

/// The re-pins `naming` names from the pins `dir`'s HEAD holds to `lock`'s,
/// then `annotations`.
pub(crate) fn lock_notes(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    lock: Option<&LockFile>,
    naming: &Naming,
    annotations: Vec<Annotation>,
) -> Vec<Annotation> {
    let mut recorded = match lock {
        Some(lock) => repins(vcs, views, dir, views.head(vcs, dir).ok(), lock, naming),
        None => Vec::new(),
    };
    recorded.extend(annotations);
    recorded
}

/// The notes of a merge whose first parent is `first` and whose `rwv.lock`
/// is `lock`: each pin of a member `naming` names that moves from the one
/// `first`'s lock holds, then `extra`.
pub(crate) fn merge_notes(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    first: &CommitId,
    lock: &LockFile,
    naming: &Naming,
    extra: Vec<Annotation>,
) -> Vec<Annotation> {
    let mut annotations = repins(
        vcs,
        views,
        dir,
        Some(ResolvedRevisionId::from(first.clone())),
        lock,
        naming,
    );
    annotations.extend(extra);
    annotations
}

/// The re-pins `commit` records; a value that does not read as one is left
/// out.
pub(crate) fn recorded(commit: &CommitInfo) -> Vec<Repin> {
    commit
        .annotation_values(KEY)
        .filter_map(Repin::parse)
        .collect()
}

/// The pins `rwv member pin` moved `member` off, one after another, to reach
/// `pin`, newest first, as the commits of `range` record them.
pub(crate) fn moved_off(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    range: &Range,
    member: &RepoPath,
    pin: &CommitId,
) -> Result<Vec<CommitId>, VcsError> {
    let mut reached = pin.clone();
    let mut off = Vec::new();
    for commit in views.store_handle(vcs, dir)?.history().commits(range)? {
        let from = commit
            .annotation_values(KEY)
            .filter_map(Repin::parse)
            .find(|repin| {
                repin.member == *member && repin.to == reached && repin.verb == MEMBER_PIN
            })
            .and_then(|repin| repin.from);
        if let Some(from) = from {
            reached = from.clone();
            off.push(from);
        }
    }
    Ok(off)
}

/// A copy of the replayed `commit` on `parent` whose `rwv.lock` is `lock`,
/// and whose `rwv.toml` is `manifest` where that is given, its message kept,
/// each re-pin it records taken through `map` as its lock's pins were; a
/// re-pin `map` leaves moving nothing, or moving off a pin `parent`'s lock
/// does not hold, is dropped.
#[allow(clippy::too_many_arguments)]
pub(crate) fn copy_with_lock(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    commit: &CommitId,
    parent: &CommitId,
    lock: Vec<u8>,
    manifest: Option<Vec<u8>>,
    map: &mut dyn FnMut(&RepoPath, &CommitId) -> CommitId,
) -> Result<CommitId, VcsError> {
    let records = views
        .store_handle(vcs, dir)?
        .history()
        .commits(&Range::only(commit))?
        .first()
        .map(recorded)
        .unwrap_or_default();
    let had_records = !records.is_empty();
    let parent_lock = if had_records {
        views
            .store_handle(vcs, dir)?
            .history()
            .text(parent, LockFile::FILE_NAME)
            .ok()
            .flatten()
            .and_then(|text| LockFile::from_json_str(&text).ok())
    } else {
        None
    };
    let held_by_parent = |member: &RepoPath, pin: &CommitId| {
        parent_lock
            .as_ref()
            .and_then(|lock| lock.get_entry(member))
            .map(|entry| &entry.version)
            == Some(pin)
    };
    let mapped: Vec<Annotation> = records
        .into_iter()
        .filter_map(|repin| {
            let from = repin.from.as_ref().map(|from| map(&repin.member, from));
            let to = map(&repin.member, &repin.to);
            let moves = from.as_ref() != Some(&to)
                && from
                    .as_ref()
                    .is_none_or(|from| held_by_parent(&repin.member, from));
            moves.then(|| Repin { from, to, ..repin }.annotation())
        })
        .collect();
    let changes: Vec<crate::vcs::FileChange> = std::iter::once(crate::vcs::FileChange {
        path: LockFile::FILE_NAME.into(),
        content: Some(lock),
    })
    .chain(manifest.map(|content| crate::vcs::FileChange {
        path: crate::manifest::Manifest::FILE_NAME.into(),
        content: Some(content),
    }))
    .collect();
    views
        .store_handle(vcs, dir)?
        .write_commit(crate::vcs::NewCommit {
            tree: crate::vcs::TreeFrom::Changed {
                of: commit.clone(),
                changes: &changes,
            },
            parents: vec![parent.clone()],
            message: crate::vcs::MessageFrom::Like {
                of: commit.clone(),
                key: KEY,
                notes: &mapped,
            },
            authorship: crate::vcs::Authorship::Of(commit.clone()),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(fill: char) -> CommitId {
        CommitId::parse(&fill.to_string().repeat(40)).unwrap()
    }

    #[test]
    fn a_member_path_holding_slashes_spaces_and_quotes_reads_back_whole() {
        for member in ["github/o/lib", "deps/with space/x", "odd\"name/x", "a"] {
            let Ok(member) = RepoPath::new(member) else {
                continue;
            };
            for from in [None, Some(id('a'))] {
                let repin = Repin {
                    member: member.clone(),
                    from,
                    to: id('b'),
                    verb: "member set-branch".to_owned(),
                };
                assert_eq!(Repin::parse(&repin.value()), Some(repin));
            }
        }
    }

    #[test]
    fn a_value_missing_a_field_or_holding_a_short_id_reads_as_nothing() {
        let full = id('c');
        for value in [
            String::new(),
            format!("\"m\" none {}", full.as_str()),
            format!("\"m\" none {} ", full.as_str()),
            format!("\"m\" abc {} lock", full.as_str()),
            format!("\"m\"none {} lock", full.as_str()),
            format!("m none {} lock", full.as_str()),
        ] {
            assert_eq!(Repin::parse(&value), None, "{value}");
        }
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = crate::test_env::command("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn copied_records(parent_pin: CommitId, map_to: impl Fn(&CommitId) -> CommitId) -> Vec<Repin> {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q", "-b", "main"]);
        std::fs::write(
            dir.join(LockFile::FILE_NAME),
            format!(
                r#"{{"repositories":{{"m":{{"type":"git","url":"u","version":"{}"}}}}}}"#,
                parent_pin.as_str()
            ),
        )
        .unwrap();
        git(dir, &["add", LockFile::FILE_NAME]);
        git(dir, &["commit", "-q", "-m", "base"]);
        let parent = CommitId::parse(&git(dir, &["rev-parse", "HEAD"])).unwrap();
        let (from, to) = (id('a'), id('b'));
        let message = format!(
            "lock\n\n{KEY}: \"m\" {} {} member pin",
            from.as_str(),
            to.as_str()
        );
        git(dir, &["commit", "-q", "--allow-empty", "-m", &message]);
        let commit = CommitId::parse(&git(dir, &["rev-parse", "HEAD"])).unwrap();
        let vcs = crate::git::git_vcs();
        let copy = copy_with_lock(
            vcs.as_ref(),
            &crate::views::Views::new(),
            dir,
            &commit,
            &parent,
            b"{}".to_vec(),
            None,
            &mut |_, pin| map_to(pin),
        )
        .unwrap();
        let store = vcs.open_store(dir).unwrap();
        let info = store.history().commits(&Range::only(&copy)).unwrap();
        recorded(&info[0])
    }

    /// What [`moved_off`] reads for `m` at pin `d`, where each of `records`
    /// is a commit's, oldest first.
    fn moved_off_to_d(records: &[&str]) -> Vec<CommitId> {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q", "-b", "main"]);
        for record in records {
            let message = format!("lock\n\n{KEY}: {record}");
            git(dir, &["commit", "-q", "--allow-empty", "-m", &message]);
        }
        let tip = CommitId::parse(&git(dir, &["rev-parse", "HEAD"])).unwrap();
        moved_off(
            crate::git::git_vcs().as_ref(),
            &crate::views::Views::new(),
            dir,
            &Range::reached_by(&tip),
            &RepoPath::new("m").unwrap(),
            &id('d'),
        )
        .unwrap()
    }

    fn record(member: &str, from: char, to: char, verb: &str) -> String {
        format!(
            "\"{member}\" {} {} {verb}",
            id(from).as_str(),
            id(to).as_str()
        )
    }

    #[test]
    fn the_pins_a_member_was_moved_off_are_followed_back_from_the_pin_it_has() {
        let (first, second) = (
            record("m", 'f', 'e', MEMBER_PIN),
            record("m", 'e', 'd', MEMBER_PIN),
        );
        assert_eq!(moved_off_to_d(&[&first, &second]), vec![id('e'), id('f')]);
        assert_eq!(moved_off_to_d(&[&second, &first]), vec![id('e')]);
    }

    #[test]
    fn a_re_pin_of_another_member_by_another_verb_or_to_another_pin_moves_the_member_off_nothing() {
        for other in [
            record("n", 'f', 'd', MEMBER_PIN),
            record("m", 'f', 'd', "member set-branch"),
            record("m", 'f', 'e', MEMBER_PIN),
        ] {
            assert_eq!(moved_off_to_d(&[&other]), Vec::new(), "{other}");
        }
    }

    #[test]
    fn a_copied_record_takes_both_its_pins_through_the_lock_s_re_map() {
        let records = copied_records(
            id('c'),
            |pin| {
                if *pin == id('a') {
                    id('c')
                } else {
                    id('d')
                }
            },
        );
        assert_eq!(
            records
                .iter()
                .map(|r| (r.from.clone(), r.to.clone()))
                .collect::<Vec<_>>(),
            vec![(Some(id('c')), id('d'))]
        );
    }

    #[test]
    fn a_copied_record_the_re_map_leaves_moving_nothing_is_dropped() {
        assert!(copied_records(id('e'), |_| id('e')).is_empty());
    }

    #[test]
    fn a_copied_record_moving_off_a_pin_its_new_parent_does_not_hold_is_dropped() {
        let records = copied_records(
            id('f'),
            |pin| {
                if *pin == id('a') {
                    id('c')
                } else {
                    id('d')
                }
            },
        );
        assert!(records.is_empty());
    }
}
