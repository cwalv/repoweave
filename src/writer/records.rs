//! What a store still has of a checkout that is gone. Before an entry stands one commit
//! is made that leads to all that nothing else leads to. Once that has ended, a restore
//! point is made of the commit and the record goes, so nothing in between has to be
//! brought on or back.

use super::aside::Aside;
use super::clones::{changed, is_whole};
use super::linked::linked_of;
use super::{disk, Ended, Entry, Run, Way};
use crate::path_spelling::CanonicalPath;
use crate::plan::linked::OfLinked;
use crate::plan::records::OfRecord;
use crate::plan::{Change, Left};
use crate::vcs::{AllInIt, BackupName, Still, ToKeep, VcsError};
use crate::whose::change::{CheckoutAt, RefAt, StoreAt, Thing};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One that an entry has go, by itself or for a new checkout in its place.
pub(super) struct Gone<'e> {
    pub(super) at: &'e CheckoutAt,
    pub(super) store: &'e StoreAt,
    pub(super) kept: Option<&'e ToKeep>,
    id: &'e str,
    holds: Option<&'e AllInIt>,
}

impl<'e> Gone<'e> {
    fn of(it: &'e OfRecord) -> Self {
        Self {
            at: &it.at,
            store: &it.store,
            kept: it.kept.as_ref(),
            id: &it.id,
            holds: Some(&it.holds),
        }
    }

    pub(super) fn left_by(it: &'e OfLinked) -> Option<Self> {
        Some(Self {
            at: &it.sides.at,
            store: &it.store,
            kept: it.kept.as_ref(),
            id: it.gone.as_ref()?,
            holds: None,
        })
    }
}

pub(super) fn gone_in(entry: &Entry) -> impl Iterator<Item = Gone<'_>> {
    entry.changes.iter().filter_map(|change| match change {
        Change::Record(it) => Some(Gone::of(it)),
        change => linked_of(change).and_then(Gone::left_by),
    })
}

/// A record on its way out, or what is left of it.
pub(super) struct ToForget {
    at: CheckoutAt,
    store: StoreAt,
    id: String,
    holds: Option<AllInIt>,
    kept: Option<ToKeep>,
    /// `None` once it was moved to where it's deleted.
    record: Option<PathBuf>,
    pub(super) going: PathBuf,
}

fn records(entry: &Entry) -> impl Iterator<Item = &OfRecord> {
    entry.changes.iter().filter_map(|change| match change {
        Change::Record(it) => Some(it),
        _ => None,
    })
}

/// Those that go for themselves, where `entry` went on.
fn that_go(entry: &Entry) -> impl Iterator<Item = &OfRecord> {
    let went_on = matches!(&entry.ended, Some(how) if how.way == Way::On);
    records(entry).filter(move |_| went_on)
}

/// Where the checkouts of `entry`'s records stood by what their stores say, as long as
/// nothing is there again: nobody works on the branch that such a record still has.
pub(super) fn still_gone<'e>(
    entry: &'e Entry,
    root: &'e Path,
) -> impl Iterator<Item = CheckoutAt> + 'e {
    let gone = records(entry).filter(|it| !is_back(it));
    gone.map(|it| stood(&it.at, entry, root))
}

/// No git writes a record anew where the weave was moved since.
fn stood(at: &CheckoutAt, entry: &Entry, root: &Path) -> CheckoutAt {
    CheckoutAt(entry.head.stood_at(&at.0, root))
}

fn is_back(it: &OfRecord) -> bool {
    !matches!(disk::exists(&it.at.0), Ok(false))
}

/// Those whose folder came back after the last look, each named.
pub(super) fn that_stay(entry: &Entry) -> impl Iterator<Item = Left> + '_ {
    that_go(entry).filter(|it| is_back(it)).map(|it| Left {
        thing: it.thing(),
        why: "its folder was gone and is there again, so its store still has it".to_owned(),
    })
}

/// Those of `entry`, which nobody goes on with.
pub(super) fn all_stay(entry: &Entry) -> Vec<Left> {
    let stays = records(entry).map(|it| Left {
        thing: it.thing(),
        why: "its folder is gone, and its store still has it".to_owned(),
    });
    stays.collect()
}

impl Run<'_, '_> {
    /// Have a commit lead to what only the records of checkouts that are gone lead to,
    /// and `entry` say what restore point is to be made of it: of those that go, and of
    /// those that new ones take the place of.
    pub(super) fn keep_what_is_gone(&self, entry: &mut Entry) -> Result<(), String> {
        let files = self.writer.files;
        for change in &mut entry.changes {
            let (at, store, kept) = match change {
                Change::Record(it) => (&it.at, &it.store, &mut it.kept),
                Change::Linked(it) if it.gone.is_some() => (&it.sides.at, &it.store, &mut it.kept),
                _ => continue,
            };
            *kept = self
                .effects
                .make("keep what a checkout that is gone left", |by| {
                    files.commit_of_gone(by, store, at)
                })
                .map_err(|e| format!("{at}: {e:#}"))?;
        }
        Ok(())
    }

    /// What is still to do for `it` of `entry`, unless its record `stays`. Where git
    /// cleared that away meanwhile, the restore point is still owed.
    pub(super) fn to_forget(
        &self,
        it: &Gone<'_>,
        entry: &Entry,
        stays: impl Fn(&Path) -> bool,
    ) -> Option<ToForget> {
        let stood = stood(it.at, entry, &self.entries.root);
        let stands = self.record_at(it.store, it.id, &stood);
        let has_it_stay = stands.as_deref().is_some_and(stays);
        let going = self.aside_of_record(it, entry.id()).going().join(it.id);
        let is_owed = || {
            let isnt_made = || matches!(self.restore_point_of(it), Ok(None));
            !has_it_stay && it.kept.is_some() && isnt_made()
        };
        let record = stands.filter(|_| !has_it_stay);
        let is_left = record.is_some() || is_whole(&going) || is_owed();
        is_left.then(|| ToForget {
            at: it.at.clone(),
            store: it.store.clone(),
            id: it.id.to_owned(),
            holds: it.holds.cloned(),
            kept: it.kept.cloned(),
            record,
            going,
        })
    }

    fn aside_of_record(&self, it: &Gone<'_>, id: &str) -> Aside {
        let lock = self.writer.untouched.lock_of(it.store, it.id);
        let records = lock.ancestors().nth(2).unwrap_or(&it.store.0);
        Aside::beside(records, id)
    }

    pub(super) fn asides_of_records(&self, entry: &Entry) -> Vec<Aside> {
        let root = &self.entries.root;
        let here = gone_in(entry).filter(|it| !entry.head.is_elsewhere(&it.store.0, root));
        here.map(|it| self.aside_of_record(&it, entry.id()))
            .collect()
    }

    /// The records that are still to be removed for `entry`.
    pub(super) fn records_that_go(&self, entry: &Entry) -> Vec<ToForget> {
        let is_here = |it: &&OfRecord| {
            let root = &self.entries.root;
            let mut places = [&it.at.0, &it.store.0].into_iter();
            places.all(|at| !entry.head.is_elsewhere(at, root))
        };
        let gone = that_go(entry).filter(is_here);
        gone.filter_map(|it| self.to_forget(&Gone::of(it), entry, |_| is_back(it)))
            .collect()
    }

    /// Why it stays where something in it isn't as it was. It's the last look.
    pub(super) fn has_changed(&self, it: &ToForget) -> Option<Left> {
        it.record.as_ref()?;
        let untouched = self.writer.untouched;
        let still = untouched.record_still_holds(&it.store, &it.id, it.holds.as_ref()?);
        let still = still.map_err(|e| format!("{e:#}"));
        (still != Ok(Still::AsItWas)).then(|| Left {
            thing: Thing::Checkout(it.at.clone()),
            why: format!(
                "its folder is gone, and its store still has its record: {}",
                changed(still)
            ),
        })
    }

    pub(super) fn forget_record(&self, it: &ToForget, ended: &mut Ended) -> Result<(), String> {
        if let Some(left) = self.has_changed(it) {
            ended.left.push(left);
            return Ok(());
        }
        let of_it = |why: String| format!("what is left of the record of {} {why}", it.at);
        if let Some(kept) = &it.kept {
            let files = self.writer.files;
            self.effects
                .make("make a restore point of it", |by| {
                    files.keep(by, &it.store, kept)
                })
                .map_err(|e| of_it(format!("stays: {e:#}")))?;
            let (at, name) = (it.at.clone(), kept.name.clone());
            ended.restore_points.insert(at, name);
        }
        let what = "remove the record of a checkout that was gone";
        self.delete_by_way_of(&it.going, what, it.record.as_deref(), None)
            .map_err(of_it)
    }

    /// Those that were made for `entry`, as the store says.
    pub(super) fn restore_points_of(&self, entry: &Entry) -> BTreeMap<CheckoutAt, BackupName> {
        let made = gone_in(entry);
        made.filter_map(|it| Some((it.at.clone(), self.restore_point_of(&it).ok()??)))
            .collect()
    }

    fn restore_point_of(&self, it: &Gone<'_>) -> Result<Option<BackupName>, VcsError> {
        let Some(ToKeep { name, commit }) = it.kept else {
            return Ok(None);
        };
        let at = RefAt::RestorePoint {
            store: it.store.clone(),
            name: name.clone(),
            mark: None,
        };
        let stands = self.writer.refs.stands(&at)?;
        Ok(stands.filter(|tip| tip == commit).map(|_| name.clone()))
    }

    /// The folder that `store` has as the record `id`, if that is of a checkout at `at`.
    pub(super) fn record_at(&self, store: &StoreAt, id: &str, at: &CheckoutAt) -> Option<PathBuf> {
        let untouched = self.writer.untouched;
        let record = untouched.lock_of(store, id).parent()?.to_path_buf();
        let leads = untouched.recorded_at(store, id).ok()??;
        (CanonicalPath::of(&leads) == CanonicalPath::of(&at.0)).then_some(record)
    }

    pub(super) fn clear_folders_of_records(&self, entry: &Entry) {
        for it in that_go(entry) {
            if !entry.head.is_elsewhere(&it.at.0, &self.entries.root) {
                self.clear_folders(&it.at.0, it.makes.len());
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use crate::git::git_command_in_test;
    use crate::plan::{planned, Draft, Plan, Planned};
    use crate::vcs::CommitId;
    use crate::whose::change::{CheckoutAt, RootAt};
    use crate::writer::effects::SeesEach;
    use crate::writer::on_disk::sample::{git, made, Weave};
    use crate::writer::{Ended, NotWritten, Outcome};
    use std::path::{Path, PathBuf};

    /// A checkout of "b" at `at` with something staged, whose folder lies elsewhere now.
    fn removed(weave: &Weave, at: &str, is_staged: bool) -> PathBuf {
        let at = weave.dir.join(at);
        let args = ["worktree", "add", "-q", "-b", "side"];
        let args = [&args[..], &[at.to_str().unwrap(), "refs/x/two"]].concat();
        git(&weave.dir.join("b"), &args);
        if is_staged {
            std::fs::write(at.join("staged"), "only there").unwrap();
            git(&at, &["add", "staged"]);
        }
        let away = weave.dir.join("away");
        std::fs::rename(&at, &away).unwrap();
        away
    }

    fn goes(weave: &Weave, at: &str, draft: &mut Draft<CommitId>) {
        let at = CheckoutAt(weave.dir.join(at));
        let now = weave.writer().snapshot();
        let goes = now.record_that_goes(&at, &weave.store("b")).unwrap();
        draft.takes_record_away(goes);
        draft.moves(weave.branch("b", "side"), None);
    }

    fn plan(weave: &Weave, at: &str) -> Plan {
        weave.plan(|draft| goes(weave, at, draft))
    }

    struct Before<F: Fn(&str)>(F);

    impl<F: Fn(&str)> SeesEach for Before<F> {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            (self.0)(what);
        }

        fn after(&self, _: usize) {}
    }

    fn write(weave: &Weave, plan: &Plan, deed: impl Fn(&str)) -> Outcome<Option<Ended>> {
        let watch = Before(deed);
        let writer = weave.watched(&watch);
        writer.write(plan, &weave.typed("write")).this
    }

    fn has_a_record(weave: &Weave) -> bool {
        let list = ["worktree", "list", "--porcelain"];
        let list = git(&weave.dir.join("b"), &list);
        list.contains("branch refs/heads/side") || list.contains("/side\n")
    }

    fn points(weave: &Weave) -> String {
        let points = ["for-each-ref", "--format=%(refname)", "refs/rwv/backup"];
        git(&weave.dir.join("b"), &points)
    }

    #[test]
    fn a_record_goes_with_its_branch_and_only_what_nothing_else_leads_to_is_kept() {
        for is_staged in [true, false] {
            let (_dir, weave) = made();
            removed(&weave, "side", is_staged);
            assert_eq!(points(&weave), "");
            let plan = plan(&weave, "side");
            let named: Vec<String> = plan.left().iter().map(ToString::to_string).collect();
            assert_eq!(named.len(), usize::from(is_staged), "{named:?}");
            let ended = write(&weave, &plan, |_| {}).unwrap().unwrap();
            assert_eq!(ended.left, []);
            assert!(!has_a_record(&weave));
            assert_eq!(weave.stands("b", "refs/heads/side"), None);
            assert_eq!(points(&weave).is_empty(), !is_staged);
            if is_staged {
                let points = git(
                    &weave.dir.join("b"),
                    &["rev-list", "--objects", "--glob=refs/rwv/backup"],
                );
                assert!(points.contains(" staged"), "{points}");
            }

            let id = weave.store("a");
            let entry = weave.writer().finished(&id).unwrap().remove(0).unwrap();
            let back = weave.writer().taking_back(&entry).unwrap();
            let why: Vec<String> = back.left().iter().map(ToString::to_string).collect();
            assert!(why[0].contains("nothing to bring back"), "{why:?}");
            write(&weave, &back, |_| {}).unwrap();
            assert!(weave.stands("b", "refs/heads/side").is_some());
            assert!(!has_a_record(&weave));
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    /// The commit that only the record of each of [`Weave::WITH_MORE`] leads to, in the
    /// last of them in its submodule's store.
    fn commit_only_in(weave: &Weave, name: &str) -> String {
        std::fs::read_to_string(weave.dir.join(format!("only-in-{name}"))).unwrap()
    }

    fn record_of(weave: &Weave, name: &str) -> PathBuf {
        weave.dir.join("b/.git/worktrees").join(name)
    }

    fn submodules_store(weave: &Weave) -> PathBuf {
        record_of(weave, "has-a-store").join("modules/in/sub")
    }

    /// Checkouts of "b" with something staged, in which a rebase or a merge is stopped
    /// or a submodule has a commit of its own, and whose folders are gone.
    pub(in crate::writer) fn make_with_more(weave: &Weave) {
        let b = weave.dir.join("b");
        for name in Weave::WITH_MORE {
            let at = weave.dir.join(name);
            let add = ["worktree", "add", "-q", "-b", name];
            git(
                &b,
                &[&add[..], &[at.to_str().unwrap(), "refs/x/two"]].concat(),
            );
            let commits = |text: &str| {
                std::fs::write(at.join("f"), format!("{text} {name}")).unwrap();
                git(&at, &["commit", "-q", "-a", "-m", text]);
                git(&at, &["rev-parse", "HEAD"])
            };
            let only_there = match name {
                "has-a-store" => {
                    let source = weave.dir.join("source");
                    std::fs::create_dir(&source).unwrap();
                    git(&source, &["init", "-q", "-b", "main"]);
                    git(&source, &["commit", "-q", "--allow-empty", "-m", "one"]);
                    let adds = ["-c", "protocol.file.allow=always", "submodule", "-q", "add"];
                    let adds = [&adds[..], &[source.to_str().unwrap(), "in/sub"]].concat();
                    git(&at, &adds);
                    git(&at, &["commit", "-q", "-m", "has it"]);
                    std::fs::remove_dir_all(source).unwrap();
                    let sub = at.join("in/sub");
                    git(&sub, &["commit", "-q", "--allow-empty", "-m", "own"]);
                    git(&sub, &["rev-parse", "HEAD"])
                }
                _ => {
                    let theirs = commits("theirs");
                    git(&at, &["reset", "-q", "--hard", "refs/x/two"]);
                    commits("ours");
                    let args = [name.strip_suffix('s').unwrap(), &theirs];
                    let stops = git_command_in_test()
                        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                        .args(args)
                        .current_dir(&at)
                        .output();
                    assert!(!stops.unwrap().status.success(), "{args:?}");
                    theirs
                }
            };
            std::fs::write(weave.dir.join(format!("only-in-{name}")), only_there).unwrap();
            weave.stage_what_only_it_has(&at);
            std::fs::remove_dir_all(at).unwrap();
        }
    }

    pub(in crate::writer) fn with_more_go(weave: &Weave, draft: &mut Draft<CommitId>) {
        let now = weave.writer().snapshot();
        for name in Weave::WITH_MORE {
            let at = CheckoutAt(weave.dir.join(name));
            let goes = now.record_that_goes(&at, &weave.store("b")).unwrap();
            draft.takes_record_away(goes);
            draft.moves(weave.branch("b", name), None);
        }
    }

    fn with_more() -> (tempfile::TempDir, Weave, Plan) {
        let (dir, weave) = made();
        make_with_more(&weave);
        let plan = weave.plan(|draft| with_more_go(&weave, draft));
        (dir, weave, plan)
    }

    fn told_points(ended: &Ended) -> Vec<(PathBuf, String)> {
        let told = ended.restore_points.iter();
        told.map(|(at, name)| (at.0.clone(), format!("refs/rwv/backup/{name}")))
            .collect()
    }

    #[test]
    fn a_record_goes_with_a_stop_or_a_store_in_it_and_one_restore_point_has_the_rest() {
        let (_dir, weave, _) = with_more();
        // What a killed git or rwv left there is nobody's.
        for left in ["index.lock", "rwv-scratch-4000000-0"] {
            std::fs::write(record_of(&weave, "merges").join(left), "").unwrap();
        }
        let plan = weave.plan(|draft| with_more_go(&weave, draft));
        assert_eq!(plan.left().len(), 3, "{:?}", plan.left());
        let ended = write(&weave, &plan, |_| {}).unwrap().unwrap();
        assert_eq!(ended.left, []);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        let told = told_points(&ended);
        assert_eq!(points(&weave).lines().count(), 3);
        let b = weave.dir.join("b");
        for name in Weave::WITH_MORE {
            assert!(!record_of(&weave, name).exists());
            let of_it = |(at, _): &&(PathBuf, String)| at.ends_with(name);
            let (_, point) = told.iter().find(of_it).unwrap();
            assert!(points(&weave).contains(point), "{point}");
            let text = git(&b, &["show", &format!("{point}:staged")]);
            assert!(text.ends_with(name), "{text}");
            let leads = git(&b, &["rev-list", point]);
            let its = commit_only_in(&weave, name);
            assert_eq!(leads.contains(&its), name != "has-a-store", "{name}");
            if name != "has-a-store" {
                let holds = git(&b, &["log", "--format=%s", point]);
                let stages = holds.lines().filter(|what| what.contains("stage"));
                assert!(stages.count() >= 2, "{holds}");
            }
        }
    }

    fn commits_in_the_store(weave: &Weave) -> String {
        let store = submodules_store(weave);
        let here = ["--git-dir=.", "--work-tree=."];
        let commits = ["commit", "-q", "--allow-empty", "-m", "late"];
        git(&store, &[&here[..], &commits].concat());
        git(
            &store,
            &["--git-dir=.", "--work-tree=.", "rev-parse", "HEAD"],
        )
    }

    fn goes_on_with_the_merge(weave: &Weave) -> String {
        let (record, files) = (record_of(weave, "merges"), weave.dir.join("again"));
        std::fs::create_dir_all(&files).unwrap();
        std::fs::write(files.join("f"), "answered").unwrap();
        let here = format!("--work-tree={}", files.display());
        let record = format!("--git-dir={}", record.display());
        let at = [record.as_str(), here.as_str()];
        git(&files, &[&at[..], &["add", "f"]].concat());
        git(&files, &[&at[..], &["rev-parse", ":f"]].concat())
    }

    /// The record that somebody works in, and what they have there then.
    type Works = (&'static str, fn(&Weave) -> String);

    const WORK: [Works; 2] = [
        ("has-a-store", commits_in_the_store),
        ("merges", goes_on_with_the_merge),
    ];

    fn has_it_still(weave: &Weave, name: &str, id: &str) {
        let at = match name {
            "has-a-store" => submodules_store(weave),
            _ => record_of(weave, name),
        };
        let here = ["--git-dir=.", "--work-tree=."];
        let asks = match name {
            "has-a-store" => "HEAD",
            _ => ":f",
        };
        assert_eq!(git(&at, &[&here[..], &["rev-parse", asks]].concat()), id);
    }

    #[test]
    fn where_somebody_worked_in_a_record_since_it_was_planned_nothing_goes() {
        for (name, works) in WORK {
            let (_dir, weave, plan) = with_more();
            let theirs = works(&weave);
            let Err(NotWritten::Moved(what)) = write(&weave, &plan, |_| {}) else {
                panic!("{name}: it was written");
            };
            assert!(
                what.len() == 1 && what[0].contains(name),
                "{name}: {what:?}"
            );
            has_it_still(&weave, name, &theirs);
            assert_eq!(points(&weave), "");
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn a_record_somebody_works_in_after_the_look_under_the_claims_stays_and_is_named() {
        for (name, works) in WORK {
            for when in ["write the entry", "move the refs"] {
                let (_dir, weave, plan) = with_more();
                let theirs = std::cell::RefCell::new(String::new());
                let ended = write(&weave, &plan, |what| {
                    if what == when && theirs.borrow().is_empty() {
                        theirs.replace(works(&weave));
                    }
                });
                let ended = ended.unwrap().unwrap();
                let [stays] = &ended.left[..] else {
                    panic!("{name}, {when}: {ended:?}");
                };
                let stays = stays.to_string();
                assert!(stays.contains(name), "{stays}");
                assert!(stays.contains("changed in between"), "{stays}");
                has_it_still(&weave, name, &theirs.borrow());
                assert!(ended.restore_points.keys().all(|at| !at.0.ends_with(name)));
                assert_eq!(ended.restore_points.len(), 2);
                assert_eq!(points(&weave).lines().count(), 2);
                assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
            }
        }
    }

    #[test]
    fn a_lock_that_comes_after_the_last_look_but_one_has_the_record_stay() {
        let (_dir, weave) = made();
        removed(&weave, "side", true);
        let side = weave.dir.join("side");
        let ended = write(&weave, &plan(&weave, "side"), |what| {
            if what == "move the refs" {
                let lock = ["worktree", "lock", side.to_str().unwrap()];
                git(&weave.dir.join("b"), &lock);
            }
        });
        assert_eq!(ended.unwrap().unwrap().left.len(), 1);
        assert!(record_of(&weave, "side").join("locked").exists());
    }

    #[test]
    fn a_restore_point_of_another_command_is_told_by_that_one_alone() {
        let (_dir, weave) = made();
        removed(&weave, "side", true);
        let b = weave.dir.join("b");
        let ended = write(&weave, &plan(&weave, "side"), |what| {
            if what == "make a restore point of it" {
                git(&b, &["update-ref", "refs/rwv/backup/side/other", "HEAD"]);
            }
        });
        let told = told_points(&ended.unwrap().unwrap());
        let [(at, name)] = &told[..] else {
            panic!("{told:?}");
        };
        assert_eq!(*at, weave.dir.join("side"));
        let mut all: Vec<&str> = vec!["refs/rwv/backup/side/other", name];
        all.sort_unstable();
        let stand = points(&weave);
        let mut stand: Vec<&str> = stand.lines().collect();
        stand.sort_unstable();
        assert_eq!(stand, all);
    }

    #[cfg(unix)]
    #[test]
    fn whoever_ends_a_killed_run_tells_the_one_restore_point_it_made_or_was_to_make() {
        let moments = [
            "move the refs",
            "make a restore point of it",
            "put it where it's deleted",
            "remove the record of a checkout that was gone",
            "remove a folder aside",
        ];
        for what in moments {
            let (_dir, weave) = made();
            removed(&weave, "side", true);
            weave.cut_short_before(&plan(&weave, "side"), what, 1);
            std::thread::sleep(std::time::Duration::from_millis(1100));
            let went = weave.next(&weave.writer());
            went.this.unwrap();
            let told: Vec<_> = went.before.iter().flat_map(told_points).collect();
            let [(at, name)] = &told[..] else {
                panic!("{what}: {told:?}");
            };
            assert_eq!(*at, weave.dir.join("side"), "{what}");
            assert_eq!(points(&weave), *name, "{what}");
            assert!(!has_a_record(&weave), "{what}");
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{what}");
        }
    }

    #[test]
    fn a_run_killed_before_its_entry_leaves_no_restore_point() {
        let (_dir, weave) = made();
        removed(&weave, "side", true);
        let plan = plan(&weave, "side");
        let dies = Before(|what: &str| {
            if what == "write the entry" {
                std::panic::resume_unwind(Box::new("killed"));
            }
        });
        let writer = weave.watched(&dies);
        let write = std::panic::AssertUnwindSafe(|| writer.write(&plan, &weave.typed("write")));
        assert!(std::panic::catch_unwind(write).is_err());
        assert_eq!(points(&weave), "");
        assert!(has_a_record(&weave));
    }

    /// Git may be asked to at any moment.
    #[test]
    fn what_was_to_be_kept_of_a_record_that_git_cleared_away_meanwhile_is_kept_all_the_same() {
        let (_dir, weave) = made();
        removed(&weave, "side", true);
        let ended = write(&weave, &plan(&weave, "side"), |what| {
            if what == "make a restore point of it" {
                let prune = ["worktree", "prune", "--expire=now"];
                git(&weave.dir.join("b"), &prune);
            }
        });
        assert_eq!(told_points(&ended.unwrap().unwrap()).len(), 1);

        let (_dir, weave) = made();
        removed(&weave, "side", true);
        let ended = write(&weave, &plan(&weave, "side"), |what| {
            if what == "move the refs" {
                let prune = ["worktree", "prune", "--expire=now"];
                git(&weave.dir.join("b"), &prune);
            }
        });
        let told = told_points(&ended.unwrap().unwrap());
        assert_eq!(told.len(), 1);
        assert_eq!(points(&weave), told[0].1);
    }

    #[cfg(unix)]
    #[test]
    fn a_run_owes_nothing_to_a_store_that_is_gone_since() {
        let (_dir, weave) = made();
        removed(&weave, "side", true);
        weave.cut_short_before(&plan(&weave, "side"), "make a restore point of it", 1);
        std::fs::rename(weave.dir.join("b"), weave.dir.join("elsewhere")).unwrap();
        let ended = weave.writer().end_open_in(&crate::writer::entry::Needs {
            weave: true,
            stores: Default::default(),
        });
        let ended = ended.unwrap();
        assert_eq!(ended[0].file_stays, None, "{ended:?}");
        assert_eq!(told_points(&ended[0]), []);
        assert_eq!(weave.entry_files(), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_checkout_whose_folder_comes_back_keeps_its_record() {
        let (_dir, weave) = made();
        let away = removed(&weave, "side", true);
        let side = weave.dir.join("side");
        let comes_back = |at: &Path| std::fs::rename(&away, at).unwrap();
        let first = plan(&weave, "side");
        comes_back(&side);
        let went = write(&weave, &first, |_| {});
        assert!(matches!(went, Err(NotWritten::Moved(_))), "{went:?}");
        assert!(has_a_record(&weave));

        std::fs::rename(&side, &away).unwrap();
        let went = write(&weave, &plan(&weave, "side"), |what| {
            if what == "keep what a checkout that is gone left" {
                comes_back(&side);
            }
        });
        let why = went.unwrap_err().to_string();
        assert!(why.contains("is in use in"), "{why}");
        assert!(has_a_record(&weave) && weave.stands("b", "refs/heads/side").is_some());
    }

    #[test]
    fn a_checkout_whose_folder_comes_back_after_the_last_look_is_named_and_has_all_it_had() {
        for when in ["write the entry", "move the refs"] {
            let (_dir, weave) = made();
            let away = removed(&weave, "side", true);
            let side = weave.dir.join("side");
            let ended = write(&weave, &plan(&weave, "side"), |what| {
                if what == when {
                    std::fs::rename(&away, &side).unwrap();
                }
            });
            let ended = ended.unwrap().unwrap();
            let [stays] = &ended.left[..] else {
                panic!("{when}: {ended:?}");
            };
            assert!(stays.why.contains("is there again"), "{when}: {stays}");
            assert_eq!(std::fs::read(side.join("staged")).unwrap(), b"only there");
            let staged = ["diff", "--cached", "--name-only", "refs/x/two"];
            assert_eq!(git(&side, &staged), "staged", "{when}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_weave_that_was_moved_after_a_kill_still_has_the_record_go_with_its_branch() {
        for what in [
            "move the refs",
            "remove the record of a checkout that was gone",
        ] {
            let (dir, weave) = made();
            removed(&weave, "side", true);
            weave.cut_short_before(&plan(&weave, "side"), what, 1);
            let moved = Weave {
                dir: dir.path().join("moved"),
            };
            std::fs::rename(&weave.dir, &moved.dir).unwrap();
            moved.link_member();
            let went = moved.next(&moved.writer());
            went.this.unwrap();
            assert!(!has_a_record(&moved), "{what}");
            assert_eq!(moved.stands("b", "refs/heads/side"), None, "{what}");
            assert_eq!(moved.left_by_rwv(), Vec::<PathBuf>::new(), "{what}");
        }
    }

    /// Each of them goes by itself but for a locked one.
    #[test]
    fn no_new_checkout_comes_in_the_place_of_one_whose_record_has_more_in_it() {
        use crate::plan::linked::{NewCheckout, On};
        let (_dir, weave, _) = with_more();
        let why = |name: &str, draws: &dyn Fn(&mut Draft<CommitId>)| {
            let planned = planned(&weave.writer().snapshot(), &|_, mut draft| {
                draws(&mut draft);
                Ok(Planned::Plan(draft))
            });
            match planned.unwrap() {
                Planned::Refused(why) => why,
                other => panic!("{name}: {other:?}"),
            }
        };
        let comes = |name: &str| {
            let new = NewCheckout {
                at: CheckoutAt(weave.dir.join(name)),
                on: On::None(weave.store("b"), weave.commit("b", "one")),
                bit: crate::vcs::WriteBit::Writable,
                submodules: false,
            };
            why(name, &|draft| draft.makes_checkout(new.clone()))
        };
        let b = weave.dir.join("b");
        for name in Weave::WITH_MORE {
            let has = match name {
                "has-a-store" => "the stores of its submodules are in it",
                _ => "an operation of git's is stopped in it",
            };
            assert!(comes(name).contains(has), "{}", comes(name));
            let at = weave.dir.join(name);
            git(&b, &["worktree", "lock", at.to_str().unwrap()]);
            assert!(comes(name).contains("it's locked"), "{}", comes(name));
            let goes = why(name, &|draft| with_more_go(&weave, draft));
            assert!(goes.contains("it's locked"), "{goes}");
            git(&b, &["worktree", "unlock", at.to_str().unwrap()]);
        }
    }

    #[test]
    fn a_record_that_is_none_or_that_git_is_to_keep_is_refused() {
        let (_dir, weave) = made();
        let away = removed(&weave, "side", false);
        let why = |at: &str| {
            let planned = planned(&weave.writer().snapshot(), &|_, mut draft| {
                goes(&weave, at, &mut draft);
                Ok(Planned::Plan(draft))
            });
            match planned.unwrap() {
                Planned::Refused(why) => why,
                other => panic!("{other:?}"),
            }
        };
        assert!(why("nowhere").contains("has no record of a checkout at"));
        let side = weave.dir.join("side");
        let b = weave.dir.join("b");
        git(&b, &["worktree", "lock", side.to_str().unwrap()]);
        assert!(why("side").contains("it's locked"), "{}", why("side"));
        git(&b, &["worktree", "unlock", side.to_str().unwrap()]);
        std::fs::rename(away, &side).unwrap();
        assert!(why("side").contains("a checkout is at"), "{}", why("side"));
    }

    /// What was above it may have gone with it, or not.
    #[test]
    fn a_root_goes_whose_checkout_somebody_removed_by_hand() {
        for stays in ["", "of-hand", "of-hand/github", "of-hand/github/one"] {
            let (_dir, weave) = made();
            removed(&weave, "of-hand/github/one/side", true);
            let root = weave.dir.join("of-hand");
            std::fs::remove_dir_all(&root).unwrap();
            std::fs::create_dir_all(weave.dir.join(stays)).unwrap();
            let plan = weave.plan(|draft| {
                goes(&weave, "of-hand/github/one/side", draft);
                draft.takes_root_away(RootAt(root.clone()));
            });
            let ended = write(&weave, &plan, |_| {}).unwrap().unwrap();
            assert_eq!(ended.left, [], "{stays}");
            assert!(!root.exists() && !has_a_record(&weave), "{stays}");
        }
    }
}
