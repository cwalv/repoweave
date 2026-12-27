//! A checkout on its way from a commit to another: each file by itself, as
//! every name that a person may write under, and its index, which is replaced
//! whole.
//!
//! The index is held by a lock of the VCS's own kind that this run makes, with
//! the run's id in it, so that one left by a kill is known for ours. While it
//! stands nobody else writes there, and whether the new index still waits tells
//! how far the run came.

use super::aside::{Aside, Side, Swap, Writes};
use super::{disk, Laid, Run, Stands};
use crate::liveness;
use crate::path_spelling::native_relative;
use crate::plan::OfCheckout;
use crate::whose::change::{CheckoutAt, PathAt, StoreAt};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The very bytes under a name, and whether they're a link's or a program's:
/// what the VCS calls no change is one here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Seen(String);

impl Seen {
    pub(super) fn at(at: &Path) -> Result<Option<Self>, String> {
        disk::digest_at(at).map(|digest| digest.map(Self))
    }
}

impl Side for Seen {
    fn stands_at(&self, at: &Path) -> Result<bool, String> {
        Ok(Self::at(at)?.as_ref() == Some(self))
    }
}

/// What a checkout's change found on the disk and laid there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OnDisk {
    pub(super) index: PathBuf,
    /// The index as it stood.
    was: Option<Seen>,
    /// The same paths as the change has.
    paths: BTreeMap<String, [Option<Seen>; 2]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OfPath {
    pub(super) at: PathAt,
    sides: [Option<Seen>; 2],
}

#[derive(Debug, Clone)]
pub(super) struct OfIndex {
    of: OfCheckout,
    index: PathBuf,
    was: Option<Seen>,
}

impl OfPath {
    pub(super) fn told(&self) -> (String, String) {
        let [from, to] = [("the text it had", 0), ("its new text", 1)];
        let told = |(text, n): (&str, usize)| match &self.sides[n] {
            Some(_) => text.to_owned(),
            None => "nothing".to_owned(),
        };
        (told(from), told(to))
    }

    pub(super) fn swap(&self, id: &str) -> Swap<'_, Seen> {
        let root = &self.at.checkout.0;
        let name = native_relative(&self.at.path);
        let [from, to] = &self.sides;
        Swap::of(
            &Aside::within(root, id),
            &name,
            Writes::InCheckout(root.clone()),
            root.join(&name),
            [from.as_ref(), to.as_ref()],
        )
    }
}

impl OfIndex {
    pub(super) fn checkout(&self) -> &CheckoutAt {
        &self.of.at
    }

    pub(super) fn store(&self) -> &StoreAt {
        &self.of.branch.at.store
    }

    fn aside(&self, id: &str) -> Aside {
        Aside::beside(&self.index, id)
    }

    fn lies(&self, folder: PathBuf) -> PathBuf {
        folder.join(self.index.file_name().unwrap_or_default())
    }
}

/// The pieces of `it` in the order they change: what goes makes room.
pub(super) fn pieces_of(it: &OfCheckout, on_disk: &OnDisk) -> (Vec<OfPath>, OfIndex) {
    let path = |(path, sides): (&String, &[Option<Seen>; 2])| OfPath {
        at: PathAt {
            checkout: it.at.clone(),
            path: path.clone(),
        },
        sides: sides.clone(),
    };
    let mut paths: Vec<OfPath> = on_disk.paths.iter().map(path).collect();
    paths.sort_by_key(|path| path.sides[1].is_some());
    let index = OfIndex {
        of: it.clone(),
        index: on_disk.index.clone(),
        was: on_disk.was.clone(),
    };
    (paths, index)
}

fn lock_of(index: &Path) -> PathBuf {
    index.with_extension("lock")
}

fn words(id: &str) -> String {
    format!("rwv {id}\n")
}

/// The run whose lock `lock` is, `None` where it's anybody else's.
fn holder(lock: &Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string(lock).ok()?;
    let (id, process) = text.strip_prefix("rwv ")?.split_once('\n')?;
    Some((id.to_owned(), process.to_owned()))
}

fn holds(index: &Path, id: &str) -> bool {
    holder(&lock_of(index)).is_some_and(|(holder, _)| holder == id)
}

impl Run<'_, '_> {
    fn index_of(&self, at: &CheckoutAt) -> Result<PathBuf, String> {
        let index = self.writer.files.index_of(at);
        index.map_err(|e| format!("{at}: {e:#}"))
    }

    /// The folders aside that `it` needs: that of its files, and its index's.
    pub(super) fn asides_of(&self, it: &OfCheckout, id: &str) -> Result<[Aside; 2], String> {
        let index = self.index_of(&it.at)?;
        Ok([Aside::within(&it.at.0, id), Aside::beside(&index, id)])
    }

    /// Lay the new texts of `it` aside, as the VCS writes them.
    pub(super) fn lay_checkout(&self, it: &OfCheckout, id: &str) -> Result<(), String> {
        let new = Aside::within(&it.at.0, id).new_texts();
        let (files, to) = (self.writer.files, &it.branch.to);
        self.effects
            .make("lay the texts of a checkout aside", |by| {
                files.lay(by, &it.at, to, &it.side(1), &new)
            })
            .map_err(|e| format!("{}: {e:#}", it.at))?;
        self.effects.make("have them on the disk", disk::flush);
        Ok(())
    }

    /// Hold the index of each checkout of `laid`, and say what stands there and
    /// was laid. Whatever changes after this is told by its bytes.
    pub(super) fn hold_checkouts(&self, laid: &Laid) -> Result<Vec<OnDisk>, String> {
        let hold = |it: &OfCheckout| {
            let index = self.index_of(&it.at)?;
            self.lock_index(&index, &laid.id)?;
            let new = Aside::within(&it.at.0, &laid.id).new_texts();
            let mut paths = BTreeMap::new();
            for (path, [_, to]) in &it.paths {
                let name = native_relative(path);
                let said = |why| format!("{path} in {}: {why}", it.at);
                let laid = Seen::at(&new.join(&name)).map_err(said)?;
                if laid.is_some() != to.is_some() {
                    return Err(said("its new text wasn't laid".to_owned()));
                }
                // One that can't be read is the look's to name.
                let stands = Seen::at(&it.at.0.join(&name)).unwrap_or(None);
                paths.insert(path.clone(), [stands, laid]);
            }
            let was = Seen::at(&index)?;
            Ok(OnDisk { index, was, paths })
        };
        laid.checkouts.iter().map(hold).collect()
    }

    /// The new indexes, each made of the one that stands and is held.
    pub(super) fn make_indexes(&self, laid: &Laid, on_disk: &[OnDisk]) -> Result<(), String> {
        for (it, on_disk) in laid.checkouts.iter().zip(on_disk) {
            self.make_index(&pieces_of(it, on_disk).1, &laid.id)?;
        }
        Ok(())
    }

    fn make_index(&self, it: &OfIndex, id: &str) -> Result<(), String> {
        let new = it.lies(it.aside(id).new_texts());
        let said = |why: String| format!("the index of {}: {why}", it.of.at);
        for left in [lock_of(&new), new.clone()] {
            self.clear_if_there(&left)
                .map_err(|e| said(format!("{e:#}")))?;
        }
        self.effects
            .make("copy the index", |by| disk::keep(by, &it.index, &new))
            .map_err(|e| said(format!("{e:#}")))?;
        let files = self.writer.files;
        self.effects
            .make("note the new files in it", |by| {
                files.note_in(by, &it.of.at, &it.of.side(1), &new)
            })
            .map_err(|e| said(format!("{e:#}")))
    }

    /// Claimed is the store already, so a lock with a run's words whose process
    /// is gone and whose entry never came waits for nobody.
    fn lock_index(&self, index: &Path, id: &str) -> Result<(), String> {
        let lock = lock_of(index);
        let text = words(id) + &liveness::holder_body();
        for last in [false, true] {
            if holds(index, id) {
                return Ok(());
            }
            let made = self.effects.make("lock the index", |by| {
                disk::publish(by, &lock, text.as_bytes())
            });
            let Err(why) = made else { return Ok(()) };
            let is_nobodys = holder(&lock).is_some_and(|(of, process)| {
                let entry = self.entries.file_of(&of);
                liveness::holder_is_gone(&process) && matches!(disk::exists(&entry), Ok(false))
            });
            if last || !is_nobodys {
                return Err(match disk::exists(&lock) {
                    Ok(true) => format!(
                        "{} stands there, which can be removed once no git runs there",
                        lock.display()
                    ),
                    _ => format!("{}: {}", lock.display(), disk::said(&why)),
                });
            }
            self.clear_if_there(&lock)
                .map_err(|e| format!("{}: {e:#}", lock.display()))?;
        }
        Ok(())
    }

    /// Somebody else's lock stays.
    pub(super) fn unlock_index(&self, index: &Path, id: &str) {
        if holds(index, id) {
            let _ = self.clear_if_there(&lock_of(index));
        }
    }

    /// Without an entry all that lies aside is new, and the lock holds nothing.
    pub(super) fn let_go_of_checkouts(&self, laid: &Laid) {
        for it in &laid.checkouts {
            let Ok(asides) = self.asides_of(it, &laid.id) else {
                continue;
            };
            for aside in asides {
                let new = aside.new_texts();
                let _ = self.effects.make("sweep new texts nobody waits for", |by| {
                    disk::sweep_aside(by, &new)
                });
            }
        }
    }

    pub(super) fn unlock_all(&self, laid: &Laid) {
        for it in &laid.checkouts {
            if let Ok(index) = self.index_of(&it.at) {
                self.unlock_index(&index, &laid.id);
            }
        }
    }

    pub(super) fn index_stands(&self, it: &OfIndex, id: &str) -> Result<Stands, String> {
        let waits = disk::exists(&it.lies(it.aside(id).new_texts()));
        let waits = waits.map_err(|e| format!("{e:#}"))?;
        let is_as_it_was = Seen::at(&it.index)? == it.was;
        Ok(match (is_as_it_was, holds(&it.index, id)) {
            (true, _) => Stands::From,
            (false, true) if !waits => Stands::To { ours: true },
            (false, false) if !waits => Stands::Beyond,
            _ => Stands::Theirs(format!("the index of {} was changed", it.of.at)),
        })
    }

    pub(super) fn index_on(&self, it: &OfIndex, id: &str) -> Result<(), String> {
        self.lock_index(&it.index, id)?;
        if Seen::at(&it.index)? != it.was {
            return Err("it was changed in between".to_owned());
        }
        let new = it.lies(it.aside(id).new_texts());
        if !disk::exists(&new).map_err(|e| format!("{e:#}"))? {
            self.make_index(it, id)?;
        }
        let files = self.writer.files;
        self.effects
            .make("have it know the new files", |by| {
                files.refresh(by, &it.of.at, &new)
            })
            .map_err(|e| format!("{e:#}"))?;
        let old = it.lies(it.aside(id).old_texts());
        self.effects
            .make("keep what stands aside", |by| {
                disk::keep(by, &it.index, &old)
            })
            .map_err(|e| format!("{e:#}"))?;
        self.put_index(it, &new)
    }

    pub(super) fn index_back(&self, it: &OfIndex, id: &str) -> Result<(), String> {
        self.lock_index(&it.index, id)?;
        let old = it.lies(it.aside(id).old_texts());
        match Seen::at(&old)? == it.was {
            true => self.put_index(it, &old),
            false => Err(format!("what stood isn't at {}", old.display())),
        }
    }

    fn put_index(&self, it: &OfIndex, aside: &Path) -> Result<(), String> {
        self.effects
            .make("put the index in its place", |by| {
                disk::put_over(by, aside, &it.index)
            })
            .map_err(|e| format!("{e:#}"))
    }

    /// Both indexes are the run's own, and so is the lock. The one that stood
    /// stays where the run ended with everything where it was.
    pub(super) fn let_go_of_index(&self, it: &OfIndex, id: &str, keeps: bool) -> Option<PathBuf> {
        self.unlock_index(&it.index, id);
        let aside = it.aside(id);
        let (new, old) = (it.lies(aside.new_texts()), it.lies(aside.old_texts()));
        let stays = (keeps && matches!(disk::exists(&old), Ok(true))).then(|| old.clone());
        for file in [lock_of(&new), new, old] {
            if stays.as_ref() != Some(&file) {
                let _ = self.clear_if_there(&file);
            }
        }
        self.remove_if_ours(&aside);
        stays
    }
}

#[cfg(test)]
mod tests {
    use crate::plan::afterwards::Ground;
    use crate::plan::{Change, OfCheckout, Plan, Planned};
    use crate::vcs::{CommitId, RawRefName};
    use crate::whose::change::{BranchAt, CheckoutAt, RefAt, Thing};
    use crate::writer::effects::Watch;
    use crate::writer::on_disk::sample::{below, git, Kind, Side, Weave};
    use crate::writer::{Became, Ended, NotWritten};
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    type Does<'t> = &'t dyn Fn(&Path);

    fn made() -> (tempfile::TempDir, Weave) {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        (dir, weave)
    }

    struct Before<F: Fn(usize, &str)>(F);

    impl<F: Fn(usize, &str)> Watch for Before<F> {
        fn before(&self, n: usize, what: &str, _: &[u32]) {
            (self.0)(n, what);
        }

        fn after(&self, _: usize) {}
    }

    fn write(dir: &Path, files: &[(&str, &[u8])]) {
        for (path, bytes) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
    }

    /// The clone "b" on its branch, one commit behind what `to` made of it.
    fn between(
        weave: &Weave,
        from: &[(&str, &[u8])],
        to: impl Fn(&Path),
    ) -> (CheckoutAt, CommitId) {
        let b = weave.dir.join("b");
        write(&b, from);
        git(&b, &["add", "-A"]);
        git(&b, &["commit", "-q", "-m", "from"]);
        to(&b);
        git(&b, &["add", "-A"]);
        git(&b, &["commit", "-q", "-m", "to"]);
        let to = CommitId::parse(&git(&b, &["rev-parse", "HEAD"])).unwrap();
        git(&b, &["reset", "-q", "--hard", "HEAD~1"]);
        (CheckoutAt(b), to)
    }

    fn plan_to(weave: &Weave, at: &CheckoutAt, to: &CommitId) -> Planned<Plan> {
        let branch = BranchAt {
            store: weave.store("b"),
            branch: RawRefName::new("main"),
        };
        let planned = crate::plan::planned(&weave.writer().snapshot(), &|_, mut draft| {
            draft.brings(at.clone(), branch.clone(), to.clone());
            Ok(Planned::Plan(draft))
        });
        planned.unwrap()
    }

    #[test]
    fn what_comes_after_a_checkout_can_ask_for_it_and_for_its_branch() {
        let (_dir, weave) = made();
        let (at, to) = between(&weave, &[("f", b"one")], |b| write(b, &[("f", b"two")]));
        let main = weave.branch("b", "main");
        let RefAt::Branch(branch) = main.clone() else {
            unreachable!();
        };
        let grounds = [Thing::Checkout(at.clone()), Thing::Ref(main)].map(Ground::Written);
        let plan = weave.plan(|draft| {
            draft.brings(at.clone(), branch.clone(), to.clone());
            draft.runs(weave.tool("after"), "type it", grounds.to_vec());
        });
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        assert_eq!(went.unwrap().unwrap().way, crate::writer::Way::On);
        assert_eq!(weave.ran(), ["after"]);
    }

    fn brought(weave: &Weave, at: &CheckoutAt, to: &CommitId) -> Ended {
        let Planned::Plan(plan) = plan_to(weave, at, to) else {
            panic!("no plan");
        };
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        went.unwrap().unwrap()
    }

    fn refused(weave: &Weave, at: &CheckoutAt, to: &CommitId) -> String {
        let all = everything(&at.0);
        let Planned::Refused(why) = plan_to(weave, at, to) else {
            panic!("it was planned");
        };
        assert_eq!(everything(&at.0), all, "{why}");
        why
    }

    /// Every file with its bytes, but for git's own beside the index and HEAD.
    fn everything(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = below(dir);
        files.retain(|file| {
            let within = file.strip_prefix(dir).unwrap();
            let gits = within.strip_prefix(".git");
            gits.is_err()
                || ["index", "HEAD"]
                    .iter()
                    .any(|own| gits == Ok(Path::new(own)))
        });
        let read = |file: PathBuf| {
            let bytes = std::fs::read(&file).unwrap();
            (file, bytes)
        };
        files.into_iter().map(read).collect()
    }

    fn status(dir: &Path) -> String {
        git(dir, &["status", "--porcelain", "--untracked-files=all"])
    }

    #[test]
    fn what_differs_on_the_disk_afterwards_is_what_the_plan_names_and_git_finds_it_clean() {
        let (_dir, weave) = made();
        let member = weave.member().0;
        write(&member, &[("theirs", b"untracked"), ("stays", b"edited")]);
        std::fs::write(member.join("staged"), "staged").unwrap();
        git(&member, &["add", "staged"]);
        let theirs = status(&member);
        let before = everything(&member);
        let plan = weave.plan_of_all(&[Kind::Checkout]);
        let ended = weave.writer().write(&plan, &weave.typed("write")).this;
        let ended = ended.unwrap().unwrap();
        assert!(
            ended.told.iter().all(|told| told.became == Became::Written),
            "{ended:?}"
        );
        let after = everything(&member);
        let mut differ: Vec<_> = before.keys().chain(after.keys()).collect();
        differ.retain(|file| before.get(*file) != after.get(*file));
        differ.sort();
        differ.dedup();
        let Change::Checkout(OfCheckout { paths, .. }) = &plan.changes()[0] else {
            panic!("{plan}");
        };
        let named: Vec<_> = paths.keys().map(|path| member.join(path)).collect();
        assert_eq!(differ, named.iter().collect::<Vec<_>>());
        assert!(!member.join("goes").exists());
        assert_eq!(status(&member), theirs);
        assert_eq!(git(&member, &["diff-files", "--name-only"]), "stays");
        let log = git(&member, &["reflog", "-1", "--format=%gs", "HEAD"]);
        assert!(log.contains(&ended.id), "{log}");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        assert_eq!(
            git(&member, &["rev-parse", "HEAD"]),
            weave.commit("a", "after").as_str()
        );
    }

    #[test]
    fn an_undo_brings_every_byte_and_the_index_back() {
        let (_dir, weave) = made();
        let member = weave.member().0;
        let before = everything(&member);
        let plan = weave.plan_of_all(&[Kind::Checkout]);
        let writer = weave.writer();
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        let kept = writer.finished(&weave.store("a")).unwrap();
        let undo = writer.taking_back(kept[0].as_ref().unwrap()).unwrap();
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
        assert_eq!(everything(&member), before);
        assert_eq!(status(&member), "");
        assert!(!member.join("made").exists());
    }

    /// Git knows such an edit only by the index being no newer than the file.
    #[test]
    fn an_edit_as_long_and_as_old_as_the_text_before_is_still_seen_afterwards() {
        let (_dir, weave) = made();
        let member = weave.member().0;
        let index = weave.store("a").0.join("worktrees/member/index");
        let then = std::time::SystemTime::now() - std::time::Duration::from_secs(1000);
        let stamp = |file: &Path| {
            let file = std::fs::OpenOptions::new().append(true).open(file).unwrap();
            file.set_modified(then).unwrap();
        };
        git(&member, &["config", "core.trustctime", "false"]);
        stamp(&member.join("stays"));
        git(&member, &["update-index", "--refresh"]);
        write(&member, &[("stays", b"STAYS\n")]);
        [member.join("stays"), index]
            .iter()
            .for_each(|file| stamp(file));
        let sees = || git(&member, &["diff-files", "--name-only"]);
        assert_eq!(sees(), "stays");
        let writer = weave.writer();
        let plan = weave.plan_of_all(&[Kind::Checkout]);
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        assert_eq!(sees(), "stays");
    }

    #[test]
    fn an_edit_in_the_way_is_named_and_nothing_is_written() {
        let staged = |at: &Path| {
            std::fs::write(at.join("changes"), "staged").unwrap();
            git(at, &["add", "changes"]);
            std::fs::write(at.join("changes"), "one").unwrap();
        };
        let ways: [(&str, Does<'_>); 7] = [
            ("changes", &|at| {
                std::fs::write(at.join("changes"), "a person's").unwrap()
            }),
            ("changes", &staged),
            ("changes", &|at| {
                git(at, &["update-index", "--assume-unchanged", "changes"]);
                std::fs::write(at.join("changes"), "hidden").unwrap();
            }),
            ("changes", &|at| {
                std::fs::remove_file(at.join("changes")).unwrap()
            }),
            ("made/it", &|at| write(at, &[("made/it", b"untracked")])),
            ("made/it", &|at| drop(git(at, &["init", "-q", "made"]))),
            ("dir/it", &|at| drop(git(at, &["init", "-q", "dir"]))),
        ];
        for (n, (path, disturbs)) in ways.into_iter().enumerate() {
            let (_dir, weave) = made();
            let from: [(&str, &[u8]); 2] = [("changes", b"one"), ("dir/it", b"one")];
            let (at, to) = between(&weave, &from, |b| {
                write(
                    b,
                    &[("changes", b"two"), ("dir/it", b"two"), ("made/it", b"new")],
                );
            });
            disturbs(&at.0);
            let why = refused(&weave, &at, &to);
            assert!(why.contains(path), "{n}: {why}");
        }
    }

    #[test]
    fn a_name_that_reads_as_a_pattern_is_one_file() {
        let (_dir, weave) = made();
        let from: [(&str, &[u8]); 4] = [
            ("[id].tsx", b"one"),
            ("i.tsx", b"one"),
            ("d.tsx", b"one"),
            (":(top)x", b"one"),
        ];
        let from = &from[..if cfg!(windows) { 3 } else { 4 }];
        let (at, to) = between(&weave, from, |b| {
            write(b, &[("[id].tsx", b"two")]);
            #[cfg(unix)]
            write(b, &[("*", b"star"), (":(top)x", b"two")]);
        });
        write(&at.0, &[("i.tsx", b"edited")]);
        brought(&weave, &at, &to);
        assert_eq!(std::fs::read(at.0.join("i.tsx")).unwrap(), b"edited");
        assert_eq!(std::fs::read(at.0.join("[id].tsx")).unwrap(), b"two");
        assert_eq!(status(&at.0), "M i.tsx");
    }

    /// As git itself writes them in a clone of its own.
    #[test]
    fn texts_are_written_as_git_writes_them_there() {
        let set = |b: &Path, key: &str, value: &str| drop(git(b, &["config", key, value]));
        let ways: [(&str, Does<'_>, &str); 3] = [
            ("autocrlf", &|b| set(b, "core.autocrlf", "true"), ""),
            (
                "an attribute that comes with the commit",
                &|_| {},
                "*.txt text eol=crlf\n",
            ),
            (
                "a filter",
                &|b| {
                    set(b, "filter.up.smudge", "tr a-z A-Z");
                    set(b, "filter.up.clean", "tr A-Z a-z");
                    set(b, "filter.up.required", "true");
                },
                "*.txt filter=up\n",
            ),
        ];
        for (named, sets, attributes) in ways {
            let (_dir, weave) = made();
            let from: [(&str, &[u8]); 2] = [("in/a.txt", b"one\nmore\n"), ("bin", b"\0\n")];
            let (at, to) = between(&weave, &from, |b| {
                write(b, &[("in/a.txt", b"two\nmore\n"), ("bin", b"\0\n\n")]);
                write(b, &[(".gitattributes", attributes.as_bytes())]);
            });
            sets(&at.0);
            git(&at.0, &["checkout", "-q", "."]);
            brought(&weave, &at, &to);
            assert_eq!(status(&at.0), "", "{named}");
            let of_ours = everything(&at.0);
            git(&at.0, &["rm", "-r", "-q", "--cached", "."]);
            git(&at.0, &["reset", "-q", "--hard"]);
            for (file, bytes) in of_ours {
                if file.strip_prefix(at.0.join(".git")).is_err() {
                    assert_eq!(
                        std::fs::read(&file).unwrap(),
                        bytes,
                        "{named}: {}",
                        file.display()
                    );
                }
            }
            let text = std::fs::read(at.0.join("in/a.txt")).unwrap();
            assert_ne!(text, b"two\nmore\n", "{named}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn programs_and_links_come_as_what_they_are() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let (_dir, weave) = made();
        let from: [(&str, &[u8]); 2] = [("run", b"run"), ("link", b"a file")];
        let (at, to) = between(&weave, &from, |b| {
            std::fs::set_permissions(b.join("run"), PermissionsExt::from_mode(0o755)).unwrap();
            std::fs::remove_file(b.join("link")).unwrap();
            symlink("run", b.join("link")).unwrap();
        });
        brought(&weave, &at, &to);
        assert_eq!(status(&at.0), "");
        assert_ne!(
            at.0.join("run").metadata().unwrap().permissions().mode() & 0o100,
            0
        );
        assert_eq!(
            std::fs::read_link(at.0.join("link")).unwrap(),
            Path::new("run")
        );
    }

    #[test]
    fn a_mark_of_a_persons_and_a_submodule_beside_it_stay() {
        let (_dir, weave) = made();
        let sub = weave.dir.join("c");
        let (at, to) = between(&weave, &[("marked", b"one")], |b| {
            write(b, &[("marked", b"two")]);
        });
        let b = &at.0;
        let add = ["-c", "protocol.file.allow=always", "submodule", "add", "-q"];
        git(b, &[&add[..], &[sub.to_str().unwrap(), "sub"]].concat());
        git(b, &["update-index", "--assume-unchanged", "marked"]);
        write(b, &[("sub/f", b"edited")]);
        let of_sub = everything(&b.join("sub"));
        brought(&weave, &at, &to);
        assert_eq!(everything(&b.join("sub")), of_sub);
        assert_eq!(git(b, &["ls-files", "-v", "marked"]), "h marked");
        assert_eq!(
            git(b, &["ls-files", "-s", "sub"]).split(' ').next(),
            Some("160000")
        );
    }

    #[test]
    fn a_checkout_rwv_does_not_write_in_is_refused_by_name() {
        let ways: [(&str, Does<'_>); 4] = [
            ("sparse", &|b| {
                drop(git(b, &["config", "core.sparseCheckout", "true"]))
            }),
            ("partial", &|b| {
                drop(git(b, &["config", "remote.o.promisor", "true"]))
            }),
            ("stopped", &|b| {
                let head = git(b, &["rev-parse", "HEAD"]);
                std::fs::write(b.join(".git/MERGE_HEAD"), head + "\n").unwrap();
            }),
            ("is in use in", &|b| {
                let add = ["worktree", "add", "-q", "--force", "../again", "main"];
                git(b, &add);
            }),
        ];
        for (said, is) in ways {
            let (_dir, weave) = made();
            let (at, to) = between(&weave, &[("x", b"one")], |b| write(b, &[("x", b"two")]));
            is(&at.0);
            let why = refused(&weave, &at, &to);
            assert!(why.contains(said), "{said}: {why}");
        }
    }

    /// The branch moves only while no other checkout comes to be on it.
    #[test]
    fn a_second_checkout_that_comes_onto_the_branch_meanwhile_has_all_go_back() {
        let (_dir, weave) = made();
        let plan = weave.plan_of_all(&[Kind::Checkout]);
        let again = weave.dir.join("again");
        let add = ["worktree", "add", "-q", "--detach", again.to_str().unwrap()];
        git(&weave.dir.join("a"), &add);
        let watch = Before(|_, what: &str| {
            if what == "put the index in its place" {
                git(&again, &["symbolic-ref", "HEAD", "refs/heads/member"]);
            }
        });
        let went = weave
            .watched(&watch)
            .write(&plan, &weave.typed("write"))
            .this;
        let Err(NotWritten::WentBack(ended)) = went else {
            panic!("{went:?}");
        };
        assert!(ended.why[0].contains("again"), "{ended:?}");
        assert_eq!(weave.sides_of(plan.changes()), [Side::From]);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    /// In a folder of a person's, whichever way the run goes from there.
    #[test]
    fn a_repository_made_where_a_file_goes_or_comes_once_the_look_is_over_stays_whole() {
        for path in ["made", "goes"] {
            let (_dir, weave) = made();
            let plan = weave.plan_of_all(&[Kind::Checkout]);
            let theirs = weave.member().0.join(path);
            let watch = Before(|_, what: &str| {
                if what == "write the entry" {
                    std::fs::create_dir_all(&theirs).unwrap();
                    git(&theirs, &["init", "-q"]);
                }
            });
            let went = weave
                .watched(&watch)
                .write(&plan, &weave.typed("write"))
                .this;
            let Err(NotWritten::WentBack(ended)) = went else {
                panic!("{path}: {went:?}");
            };
            assert!(ended.why[0].contains("is a repository"), "{ended:?}");
            assert!(theirs.join(".git/HEAD").exists());
            assert!(!theirs.join("deep").exists() || path == "goes");
            assert_eq!(weave.sides_of(plan.changes()), [Side::From]);
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    /// The branch stands behind the files while the index is still held, so
    /// nothing a person types there can make a commit of the half.
    #[cfg(unix)]
    #[test]
    fn a_kill_before_the_branch_moves_lets_nobody_commit_until_the_next_command() {
        let (_dir, weave) = made();
        let plan = weave.plan_of_all(&[Kind::Checkout]);
        weave.cut_short(&plan, 1);
        let commits = crate::git::git_command_in_test()
            .args(["commit", "-q", "-a", "-m", "theirs"])
            .current_dir(weave.member().0)
            .output()
            .unwrap();
        assert!(!commits.status.success());
        let ended = weave.end_open().unwrap();
        assert_eq!(ended[0].way, crate::writer::Way::On);
        assert_eq!(weave.sides_of(plan.changes()), [Side::To]);
        assert_eq!(weave.left_by_git(), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_lock_of_gits_own_on_the_index_is_named_and_stays() {
        let (_dir, weave) = made();
        let plan = weave.plan_of_all(&[Kind::Checkout]);
        let lock = weave.store("a").0.join("worktrees/member/index.lock");
        for text in ["", "rwv another\nno process of ours"] {
            std::fs::write(&lock, text).unwrap();
            let went = weave.writer().write(&plan, &weave.typed("write")).this;
            let why = went.unwrap_err().to_string();
            assert!(why.contains(lock.to_str().unwrap()), "{why}");
            assert_eq!(std::fs::read_to_string(&lock).unwrap(), text);
            assert_eq!(weave.sides_of(plan.changes()), [Side::From]);
            assert_eq!(weave.asides(), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn as_many_effects_of_gits_are_made_for_many_paths_as_for_one() {
        let made_for = |paths: usize| {
            let (_dir, weave) = made();
            let names: Vec<String> = (0..paths).map(|n| format!("in/{n}")).collect();
            let files = |bytes: &'static [u8]| -> Vec<(&str, &[u8])> {
                names.iter().map(|name| (name.as_str(), bytes)).collect()
            };
            let (at, to) = between(&weave, &files(b"one"), |b| write(b, &files(b"two")));
            let Planned::Plan(plan) = plan_to(&weave, &at, &to) else {
                panic!("no plan");
            };
            let made = Cell::new(0);
            let of_a_path = [
                "take what stands aside",
                "put it in its place",
                "clear a text aside",
            ];
            let watch = Before(|_, what: &str| {
                made.set(made.get() + usize::from(!of_a_path.contains(&what)));
            });
            let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
            went.this.unwrap();
            assert_eq!(status(&at.0), "");
            made.get()
        };
        assert_eq!(made_for(1), made_for(100));
    }
}
