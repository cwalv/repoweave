//! `rwv restore-point restore`: what a restore point holds comes back in one
//! change, together with a restore point of what stood there.

use super::{
    checkout_here, repo_named, restore_refused, BackupRepo, LeftPathOutput,
    RestorePointRestoreJsonOutput, BACKUP_RESTORE_SCHEMA_URL,
};
use crate::add_remove::find_project;
use crate::manifest::{Manifest, RepoOperand, Role, SubmoduleRecursion};
use crate::open_entries::not_written;
use crate::parallel::OutputMode;
use crate::path_spelling::{weave_relative, CanonicalPath};
use crate::plan::afterwards::By;
use crate::plan::linked::On;
use crate::plan::snapshot::Snapshot;
use crate::plan::{Bytes, Commit, Content, Draft, FileAt, HeadAt, LeadsTo, Otherwise};
use crate::setter::tried;
use crate::state_file::StateFile;
use crate::vcs::{
    BackupName, BackupRestore, CheckoutView, CommitId, LeftWhy, NamedPath, RestorePointMark,
    ToRestore, VcsError, Version, WriteBit,
};
use crate::views::Views;
use crate::whose::change::{BranchAt, CheckoutAt, RefAt, StoreAt};
use crate::workspace::{quoted, spelled_here, WorkspaceContext};
use crate::writer::effects::Unwatched;
use crate::writer::{NotWritten, Typed, Writer};
use std::cell::RefCell;
use std::path::{Path, PathBuf};

/// The checkout that a restore point is restored in.
pub(crate) struct ItsCheckout {
    pub(crate) at: CheckoutAt,
    pub(crate) private_dir: PathBuf,
    pub(crate) store: StoreAt,
    pub(crate) bit: WriteBit,
    pub(crate) keeps_submodules: bool,
}

impl ItsCheckout {
    fn restore_point(&self, name: &BackupName, mark: Option<RestorePointMark>) -> RefAt {
        RefAt::RestorePoint {
            store: self.store.clone(),
            name: name.clone(),
            mark,
        }
    }

    /// Where `seen` has it, and the commit; `None` where it has none yet.
    pub(crate) fn head(&self, seen: &CheckoutView) -> Option<(HeadAt, CommitId)> {
        let store = self.store.clone();
        let head = match seen.on.branch() {
            None => HeadAt::Lone(store),
            Some(branch) => {
                let branch = branch.clone();
                BranchAt { store, branch }.into()
            }
        };
        Some((head, seen.on.commit()?.clone()))
    }

    /// Has `draft` restore from the restore point `name`, which stands at `tip`, in the
    /// checkout that is at `head`.
    pub(crate) fn plans<C: LeadsTo>(
        &self,
        draft: &mut Draft<C>,
        (head, on): (HeadAt, CommitId),
        (name, tip): (&BackupName, &CommitId),
        restores: &ToRestore,
    ) {
        let there = |commit: &CommitId| C::of(Commit::There(commit.clone()));
        if let Some((name, kept)) = &restores.kept {
            let mark = Some(RestorePointMark::KeptBeforeRestore);
            draft.moves(self.restore_point(name, mark), there(kept));
        }
        let mut otherwise = Otherwise::default();
        for (path, sides) in &restores.paths {
            otherwise.takes(path, sides);
        }
        let (at, bit) = (self.at.clone(), self.bit);
        if self.keeps_submodules {
            draft.keeps_submodules(&at);
        }
        let goes_to = restores.whole.as_ref().map(|whole| &whole.commit);
        let goes_to = goes_to.filter(|commit| !matches!(head, HeadAt::Lone(_)) || **commit != on);
        match (goes_to, &head) {
            // A lone HEAD that stays one isn't left.
            (Some(commit), HeadAt::Lone(_)) => {
                if let Some(to) = there(commit) {
                    draft.brings_otherwise(at, head, to, bit, &[By::Checkout], otherwise);
                }
            }
            (Some(commit), _) => {
                let on = On::None(self.store.clone(), commit.clone());
                draft.switches_otherwise(at, head, on, bit, otherwise);
            }
            (None, _) => {
                if let (false, Some(on)) = (restores.paths.is_empty(), there(&on)) {
                    draft.brings_otherwise(at, head, on, bit, &[], otherwise);
                }
            }
        }
        if let Some(whole) = &restores.whole {
            let record = whole.record.clone();
            let record = record.map(|text| Content::Text(Bytes(text)));
            self.keeps_in_private(draft, StateFile::CheckoutRecord, record);
            // Only of what the restore walks away from.
            self.keeps_in_private(draft, StateFile::CheckoutMarker, None);
        }
        if let Some(renamed) = &restores.renamed {
            draft.moves(self.restore_point(name, None), None);
            let mark = Some(RestorePointMark::SetAsideTakenBack);
            draft.moves(self.restore_point(renamed, mark), there(tip));
        }
    }

    fn keeps_in_private<C: LeadsTo>(
        &self,
        draft: &mut Draft<C>,
        file: StateFile,
        to: Option<Content>,
    ) {
        let own = file.in_dir(&self.private_dir).only_rwv_writes();
        draft.writes(FileAt::Own(own.expect("rwv alone writes it")), to);
    }
}

struct RestoredIn<'a> {
    operand: &'a RepoOperand,
    repo: BackupRepo,
    place: ItsCheckout,
    /// How it was seen before anything was planned, for the first plan alone.
    seen: RefCell<Option<CheckoutView>>,
}

impl<'a> RestoredIn<'a> {
    fn of(
        ctx: &WorkspaceContext,
        operand: &'a RepoOperand,
        name: &BackupName,
    ) -> anyhow::Result<Self> {
        let views = Views::new();
        let (checkout, mut seen) = checkout_here(&views, ctx, operand)?;
        if seen.unanchored.contains(name) {
            seen = checkout.anchor_backups(&seen)?.0;
        }
        let (project, own) = find_project(ctx)?;
        let repo = repo_named(&views, ctx, &project, operand)?;
        let dir = checkout.dir().to_path_buf();
        let store = crate::whose::removal::store_at(repo.vcs.as_ref(), &dir)?;
        let store = store.ok_or_else(|| {
            crate::untokened!(
                EnvironmentPassthrough,
                "{operand}: no checkout at {}",
                dir.display()
            )
        })?;
        let entry = match operand {
            RepoOperand::Project(_) => None,
            RepoOperand::Member(path) => Manifest::from_path(&own.join(Manifest::FILE_NAME))
                .ok()
                .and_then(|manifest| manifest.get_entry(path).cloned()),
        };
        let held = entry
            .as_ref()
            .map(|it| crate::settle::role_held_beside(&dir, it.role, Some(&project)));
        let recursion = entry.map(|it| it.recurse_submodules);
        let bit = match held {
            Some(Role::Reference) => WriteBit::ReadOnly,
            _ => WriteBit::Writable,
        };
        Ok(Self {
            operand,
            repo,
            place: ItsCheckout {
                private_dir: checkout.private_dir()?.to_path_buf(),
                at: CheckoutAt(dir),
                store,
                bit,
                keeps_submodules: recursion == Some(SubmoduleRecursion::Skip),
            },
            seen: RefCell::new(Some(seen)),
        })
    }

    fn look(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        name: &BackupName,
        what: &BackupRestore,
    ) -> anyhow::Result<ToRestore> {
        let place = &self.place;
        let from = place.restore_point(name, None);
        let Some(Commit::There(tip)) = asking.tip(&from).map_err(unread)? else {
            return Err(crate::untokened!(
                Owed,
                "{}: the store holds no restore point {name}",
                self.operand
            ));
        };
        let seen = match self.seen.take() {
            Some(seen) => seen,
            None => (*Views::new().checkout(self.repo.vcs.as_ref(), &place.at.0)?).clone(),
        };
        let keeps = crate::git::kept_texts();
        let restores = match keeps.to_restore(&place.at, &seen, (name, &tip), what) {
            Err(VcsError::Refused { refusal, .. }) => {
                return Err(restore_refused(
                    self.operand,
                    &place.at.0,
                    name.as_str(),
                    &refusal.why,
                ))
            }
            restores => restores?,
        };
        let head = place.head(&seen).ok_or_else(|| {
            crate::untokened!(
                Owed,
                "{}: it has no commit yet, and rwv can't restore anything there before it has",
                self.operand
            )
        })?;
        place.plans(draft, head, (name, &tip), &restores);
        Ok(restores)
    }
}

/// `rwv restore-point restore <repo> <name> ...`.
pub fn run_restore(
    ctx: &WorkspaceContext,
    origin_dir: &Path,
    operand: &RepoOperand,
    name: &str,
    mut what: BackupRestore,
    output: OutputMode,
) -> anyhow::Result<()> {
    let name = &BackupName::new(name);
    let here = RestoredIn::of(ctx, operand, name)?;
    if let BackupRestore::Paths { typed_in, .. } = &mut what {
        let [top, typed_at] = [&here.place.at.0, origin_dir].map(CanonicalPath::of);
        let below = typed_at.as_path().strip_prefix(top.as_path());
        *typed_in = below.ok().map(weave_relative).filter(|it| !it.is_empty());
    }
    let writer = crate::open_entries::writer(ctx.weave_root(), here.repo.vcs.as_ref(), &Unwatched);
    let typed = Typed {
        verb: "restore-point restore".to_owned(),
        args: words(operand, name, &what),
        workspace: ctx.active_path().to_path_buf(),
        kept_in: Some(here.place.store.clone()),
        takes_back: None,
        goes_on_from: None,
    };
    let look =
        |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| here.look(asking, draft, name, &what);
    let restored = restored(&writer, operand, &typed, &look)?;
    tell(operand, name, &what, &restored, output)?;
    match restored.left.is_empty() {
        true => Ok(()),
        false => Err(crate::exit_status::CompletedWithRemainder.into()),
    }
}

/// What `look` found, once it is written. Where the plan of it is refused, `look` is
/// asked once more: the files it read may have been saved before the plan was made.
fn restored(
    writer: &Writer<'_>,
    operand: &RepoOperand,
    typed: &Typed,
    look: &dyn Fn(&Snapshot<'_>, &mut Draft<Commit>) -> anyhow::Result<ToRestore>,
) -> anyhow::Result<ToRestore> {
    let mut stood = None;
    loop {
        let planned = RefCell::new(None);
        let looks = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
            planned.take();
            let restores = look(asking, draft)?;
            let stands = restores.paths.iter();
            let stands = stands.map(|(path, [stands, _])| (path.clone(), stands.clone()));
            planned.replace(Some(stands.collect::<Vec<_>>()));
            Ok(restores)
        };
        let why = match tried(writer, typed, &looks) {
            Ok(Ok(written)) => return Ok(written.came),
            Ok(Err(why)) => why,
            Err(NotWritten::Moved(moved)) => return Err(moved_twice(operand, typed, &moved)),
            Err(why) => return Err(not_written(why)),
        };
        match (planned.into_inner(), stood.take()) {
            (None, _) => return Err(why),
            (Some(stands), None) => stood = Some(stands),
            (Some(stands), Some(stood)) if stands == stood => return Err(why),
            (Some(_), Some(_)) => {
                let why = why.to_string();
                let why = why.strip_prefix("nothing was written: ").unwrap_or(&why);
                return Err(moved_twice(operand, typed, &[why.to_owned()]));
            }
        }
    }
}

fn moved_twice(operand: &RepoOperand, typed: &Typed, moved: &[String]) -> anyhow::Error {
    let line = format!("rwv {} {}", typed.verb, typed.args.join(" "));
    crate::untokened!(
        Owed,
        "{operand}: something else wrote there each time the restore was about to, so nothing \
         was written: {}. Once that has ended, type it again: {}",
        moved.join("; "),
        spelled_here(line)
    )
}

/// The restore as a person types it, after the verb.
fn words(operand: &RepoOperand, name: &BackupName, what: &BackupRestore) -> Vec<String> {
    let mut words = vec![operand.to_string(), name.to_string()];
    match what {
        BackupRestore::Whole => words.push("--whole".to_owned()),
        BackupRestore::Paths {
            paths,
            version,
            merge,
            resolve,
            ..
        } => {
            let flags = [
                (*version == Version::NextCommit, "--next-commit"),
                (*merge, "--merge"),
                (*resolve, "--resolve"),
            ];
            let given = flags.iter().filter(|(is_given, _)| *is_given);
            words.extend(given.map(|(_, flag)| (*flag).to_owned()));
            if let Some(paths) = paths {
                words.push("--".to_owned());
                words.extend(paths.iter().map(|it| quoted(Path::new(&it.to_string()))));
            }
        }
    }
    words
}

fn tell(
    operand: &RepoOperand,
    name: &BackupName,
    what: &BackupRestore,
    restored: &ToRestore,
    output: OutputMode,
) -> anyhow::Result<()> {
    let wrote = restored.paths.iter();
    let wrote = wrote.filter(|(_, [stood, came])| stood != came);
    let wrote: Vec<String> = wrote.map(|(path, _)| path.to_string()).collect();
    let detached_at = restored.whole.as_ref().map(|whole| &whole.commit);
    if output.is_json() {
        let left = restored.left.iter().map(|(path, why)| LeftPathOutput {
            path: path.to_string(),
            why: (*why).into(),
        });
        let envelope = RestorePointRestoreJsonOutput {
            schema_url: BACKUP_RESTORE_SCHEMA_URL.to_owned(),
            path: operand.to_string(),
            backup: name.to_string(),
            kept: restored.kept.as_ref().map(|(kept, _)| kept.to_string()),
            wrote,
            left: left.collect(),
            mark_again: restored.unmarked.as_ref().map(|(_, line)| line.clone()),
            detached_at: detached_at.cloned(),
        };
        outln!("{}", serde_json::to_string_pretty(&envelope)?);
        return Ok(());
    }
    if let Some((kept, _)) = &restored.kept {
        outln!(
            "{operand}: what stood is kept as restore point {kept} (`rwv restore-point show \
             {operand} {kept}`)"
        );
    }
    for path in &wrote {
        outln!("restored {path}");
    }
    for (path, why) in &restored.left {
        match why {
            LeftWhy::NotCompared => outln!(
                "left {path}: the VCS does not compare this file with its entry, so its \
                 contents are not known to be kept"
            ),
            LeftWhy::Submodule => outln!(
                "left {path}: it's a submodule, and a restore moves none to another commit; to \
                 do it by hand, check that commit out in it"
            ),
            LeftWhy::RepositoryThere => outln!(
                "left {path}: a repository of its own stands there; move it out of the way to \
                 have the file back"
            ),
            LeftWhy::Ignored => outln!(
                "left {path}: an ignored file stands there, and no path of this restore names \
                 it; to have the restore point's version, keeping this one first: {}",
                spelled_here(format!(
                    "rwv restore-point restore {operand} {name} -- {}",
                    quoted(Path::new(&path.to_lossy()))
                ))
            ),
        }
    }
    let named: &[NamedPath] = match what {
        BackupRestore::Paths {
            paths: Some(paths), ..
        } => paths,
        _ => &[],
    };
    let told = |name: &NamedPath| {
        wrote.iter().any(|path| name.covers(path))
            || restored
                .left
                .keys()
                .any(|path| name.covers(&path.to_lossy()))
    };
    for name in named.iter().filter(|name| !told(name)) {
        outln!("nothing to restore at {name}: it stands as this restore would leave it");
    }
    if named.is_empty() && detached_at.is_none() && wrote.is_empty() && restored.left.is_empty() {
        outln!("{operand}: nothing to restore: it stands as this restore would leave it");
    }
    if let Some((marked, line)) = &restored.unmarked {
        let marked: Vec<String> = marked.iter().map(ToString::to_string).collect();
        outln!(
            "{operand}: {} came back, but not marked to be new in the next commit; this marks it \
             again:\n  {line}",
            marked.join(", ")
        );
    }
    if let Some(renamed) = &restored.renamed {
        outln!(
            "{operand}: every edit restore point {name} set aside is back in the checkout; the \
             restore point stays, renamed {renamed}, and no longer counts as the only home of \
             what it holds"
        );
    }
    if let Some(at) = detached_at {
        outln!(
            "{operand}: stands detached at {}, where restore point {name} was taken",
            at.short()
        );
    }
    Ok(())
}

fn unread(it: crate::whose::facts::Unread) -> anyhow::Error {
    crate::untokened!(EnvironmentPassthrough, "{}", crate::writer::why_unread(&it))
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::vcs::Keeps;
    use crate::writer::on_disk::sample::{git, made};
    use std::cell::Cell;

    fn paths(resolve: bool) -> BackupRestore {
        BackupRestore::Paths {
            paths: None,
            typed_in: None,
            version: Version::Working,
            merge: false,
            resolve,
        }
    }

    #[test]
    fn what_is_saved_while_a_restore_is_planned_is_in_its_restore_point_or_nothing_is_written() {
        const POINT: &str = "main/0123";
        for saves in [1, 9] {
            let (_dir, weave) = made();
            let b = weave.dir.join("b");
            let text = || std::fs::read_to_string(b.join("f")).unwrap();
            let seen = || {
                (*Views::new()
                    .checkout(crate::vcs::project_vcs().as_ref(), &b)
                    .unwrap())
                .clone()
            };
            let had = text();
            std::fs::write(b.join("f"), "kept\n").unwrap();
            let at = CheckoutAt(b.clone());
            let kept = crate::git::kept_texts().keep_state(&at, Keeps::Edits(&seen()));
            let (_, kept) = kept.unwrap().unwrap();
            let point = format!("refs/rwv/backup/{POINT}");
            git(&b, &["update-ref", &point, kept.as_str()]);
            std::fs::write(b.join("f"), had).unwrap();

            let operand = RepoOperand::Member(crate::manifest::RepoPath::new("b").unwrap());
            let here = RestoredIn {
                operand: &operand,
                repo: BackupRepo {
                    operand: operand.clone(),
                    member: None,
                    dir: b.clone(),
                    vcs: crate::vcs::project_vcs(),
                    url: None,
                },
                place: ItsCheckout {
                    private_dir: b.join(crate::git::GIT_DIR_ENTRY_NAME),
                    at,
                    store: weave.store("b"),
                    bit: WriteBit::Writable,
                    keeps_submodules: false,
                },
                seen: RefCell::new(None),
            };
            let saved = Cell::new(0);
            let (name, what) = (BackupName::new(POINT), paths(false));
            let mut typed = weave.typed("restore-point restore");
            typed.args = words(&operand, &name, &what);
            let look = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
                let restores = here.look(asking, draft, &name, &what);
                if saved.get() < saves {
                    saved.set(saved.get() + 1);
                    std::fs::write(b.join("f"), format!("mine {}\n", saved.get())).unwrap();
                }
                restores
            };
            match restored(&weave.writer(), &operand, &typed, &look) {
                Ok(restored) => {
                    assert_eq!(saves, 1);
                    let (made, _) = restored.kept.unwrap();
                    assert_eq!(text(), "kept\n");
                    let mine = format!("refs/rwv/backup/{made}:f");
                    assert_eq!(git(&b, &["show", &mine]), "mine 1");
                }
                Err(why) => {
                    assert_eq!(saves, 9);
                    let said = why.to_string();
                    let line = "rwv restore-point restore b main/0123";
                    assert!(said.contains(line) && said.contains(": f"), "{said}");
                    assert_eq!(text(), "mine 2\n");
                    let all = ["for-each-ref", "--format=%(refname)", "refs/rwv/backup"];
                    assert_eq!(git(&b, &all), point);
                }
            }
        }
    }

    #[test]
    fn a_restore_is_typed_again_with_all_that_was_typed() {
        let operand = RepoOperand::Member(crate::manifest::RepoPath::new("b").unwrap());
        let name = BackupName::new("main/0123");
        let named = BackupRestore::Paths {
            paths: Some(vec![".".parse().unwrap(), "a b".parse().unwrap()]),
            typed_in: None,
            version: Version::NextCommit,
            merge: false,
            resolve: true,
        };
        let typed = |what: &BackupRestore| words(&operand, &name, what).join(" ");
        assert_eq!(typed(&BackupRestore::Whole), "b main/0123 --whole");
        assert_eq!(typed(&paths(false)), "b main/0123");
        let all = format!(
            "b main/0123 --next-commit --resolve -- . {}",
            quoted(Path::new("a b"))
        );
        assert_eq!(typed(&named), all);
    }
}
