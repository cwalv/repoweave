//! The records as part of a plan: read as the plan's look finds them, and moved
//! with everything else it changes.

use super::{Began, Fold, RecordsTo, RemoteTips, Store, Unchanged, View, WriteError, Written};
use crate::plan::snapshot::{said, Snapshot};
use crate::plan::{Commit, Draft};
use crate::vcs::{RawRefName, RemoteHandle, Vcs, VcsError};
use crate::views::Views;
use crate::whose::change::{BranchAt, RefAt, RemoteBranchAt, StoreAt};
use std::path::Path;

/// The records branch here and each records remote's copy of it, folded.
pub struct RecordsAt<'a> {
    store: Store<'a>,
    branch: RefAt,
    fold: Fold,
}

impl<'a> RecordsAt<'a> {
    /// The records of `project`, whose store is `at`. Which remotes are records
    /// remotes is taken from `views`; all else is `asking`'s to answer, so that
    /// the plan is made again where it moved.
    pub fn asked(
        asking: &Snapshot<'_>,
        vcs: &'a dyn Vcs,
        views: &'a Views,
        project: &'a Path,
        at: &StoreAt,
    ) -> anyhow::Result<Self> {
        let store = Store::open(vcs, views, project)?;
        let here = |branch: &str| {
            RefAt::Branch(BranchAt {
                store: at.clone(),
                branch: RawRefName::new(branch),
            })
        };
        let copy = |remote: &RemoteHandle, branch: &str| {
            RefAt::RemoteCopy(RemoteBranchAt {
                store: at.clone(),
                remote: remote.clone(),
                branch: RawRefName::new(branch),
            })
        };
        let tip = |of: &RefAt| {
            let unread = |it| VcsError::unreadable(project, said(&it));
            asking.tip_as(of).map_err(unread)
        };
        let records = store.project.records_branch();
        let mut tips = Vec::new();
        for remote in &store.remotes {
            tips.extend(tip(&copy(remote, records))?.map(|tip| (remote.clone(), tip)));
        }
        let exists = |name: &str| {
            let copies = store.remotes.iter().map(|remote| copy(remote, name));
            for of in std::iter::once(here(name)).chain(copies) {
                if tip(&of)?.is_some() {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        let branch = here(records);
        let fold = store.fold(tip(&branch)?, RemoteTips(tips), &exists)?;
        Ok(Self {
            store,
            branch,
            fold,
        })
    }

    /// What the plan finds, before it changes them.
    pub fn view(&self) -> &View {
        &self.fold.view
    }

    /// Have `draft` lead the records to `to`, with every change it makes to them:
    /// they're one branch, which a plan moves once. How they
    /// [began](Written::began) is for the caller to say once the plan is written,
    /// and until then what is answered here isn't so.
    pub fn leads(self, draft: &mut Draft<Commit>, to: &RecordsTo) -> Result<Written, WriteError> {
        let (tip, written) = self.store.led(self.fold, to)?;
        if written.committed {
            draft.moves(self.branch, tip.map(Commit::There));
        }
        Ok(written)
    }

    /// Have `draft` take in what the remotes' records have beyond those here, and
    /// answer how these began then.
    pub fn takes_in(self, draft: &mut Draft<Commit>) -> Result<Option<Began>, WriteError> {
        let as_they_are = RecordsTo {
            writes: Vec::new(),
            drops: Vec::new(),
            unchanged: Unchanged::Skip,
        };
        Ok(self.leads(draft, &as_they_are)?.began)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Planned;
    use crate::records::{
        changes_between, entry_path, BranchName, Entry, Record, Unchanged, Write,
    };
    use crate::vcs::CommitId;
    use crate::writer::on_disk::sample::{git, made, Weave};
    use crate::writer::{NotWritten, Outcome};
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    const HERE: &str = "refs/heads/rwv-records";
    const COPY: &str = "refs/remotes/origin/rwv-records";

    struct Records {
        _dir: tempfile::TempDir,
        weave: Weave,
        project: PathBuf,
    }

    fn declared(name: &str) -> Write {
        Write {
            branch: BranchName(name.to_owned()),
            record: Record::Declared,
        }
    }

    impl Records {
        fn made() -> Self {
            let (_dir, weave) = made();
            let weave = weave.with_remotes();
            Self {
                project: weave.dir.join("a"),
                weave,
                _dir,
            }
        }

        fn git(&self, args: &[&str]) -> String {
            git(&self.project, args)
        }

        /// The records of `names`, as another machine or command commits them
        /// after what stands at `after`, and has `at` lead there.
        fn stand(&self, at: &str, after: &str, names: &[&str]) {
            let vcs = crate::git::git_vcs();
            let store = vcs.open_store(&self.project).unwrap();
            let parent = self.weave.stands("a", after);
            let parent = parent.map(|id| CommitId::parse(&id).unwrap());
            let of = |names: Vec<String>| {
                let text = Entry::Value(Record::Declared).render().unwrap();
                let all = names.into_iter().map(|name| (name, text.clone()));
                all.collect::<BTreeMap<_, _>>()
            };
            let from = parent.as_ref().map_or(Vec::new(), |_| self.held(after));
            let to = names.iter().map(|name| (*name).to_owned()).collect();
            let commit = vcs
                .project(&self.project)
                .unwrap()
                .write_records(
                    &store,
                    &parent.into_iter().collect::<Vec<_>>(),
                    &changes_between(&of(from), &of(to)),
                    "another's",
                )
                .unwrap();
            self.git(&["update-ref", at, commit.as_str()]);
        }

        fn held(&self, at: &str) -> Vec<String> {
            let listed = self.git(&["ls-tree", "--name-only", at]);
            listed.lines().map(str::to_owned).collect()
        }

        /// Make the branch `new` with its record, and drop that of `gone`, where
        /// `meanwhile` happens once this look, whose number it gets, has the
        /// records and found where the branch is.
        fn makes_new(&self, meanwhile: &dyn Fn(usize)) -> Outcome<usize> {
            let to = RecordsTo {
                writes: vec![declared("new")],
                drops: vec![BranchName("gone".to_owned())],
                unchanged: Unchanged::Commit,
            };
            let looks = Cell::new(0);
            let went = self.writes(&to, &|asking, draft| {
                let new = self.weave.branch("a", "new");
                asking.tip(&new).unwrap();
                meanwhile(looks.replace(looks.get() + 1));
                let at = Commit::There(self.weave.commit("a", "one"));
                draft.moves(new, Some(at));
            });
            went.map(|_| looks.get())
        }

        /// How the records were led to `to`, `None` where the plan did nothing.
        fn writes(
            &self,
            to: &RecordsTo,
            beside: &dyn Fn(&Snapshot<'_>, &mut Draft<Commit>),
        ) -> Outcome<Option<Written>> {
            let vcs = crate::git::git_vcs();
            let views = Views::new();
            let last = Cell::new(None);
            let writer = self.weave.writer();
            let went = writer.write_planned::<Commit>(
                &|asking, mut draft| {
                    let at = self.weave.store("a");
                    let found =
                        RecordsAt::asked(asking, vcs.as_ref(), &views, &self.project, &at).unwrap();
                    beside(asking, &mut draft);
                    let before = self.weave.stands("a", HERE);
                    last.set(Some(found.leads(&mut draft, to).unwrap()));
                    assert_eq!(self.weave.stands("a", HERE), before);
                    Ok(Planned::Plan(draft))
                },
                &self.weave.typed("write"),
            );
            Ok(match went.this? {
                Planned::Plan(Some(_)) => last.take(),
                _ => None,
            })
        }
    }

    #[test]
    fn what_moved_since_a_plan_read_the_records_stands_beside_what_it_writes() {
        let another_command =
            |it: &Records| it.stand(HERE, HERE, &["gone", "lost", "main", "their"]);
        let a_fetch = |it: &Records| it.stand(COPY, COPY, &["gone", "main", "their"]);
        let its_branch_is_made = |it: &Records| {
            it.git(&["branch", "lost", "refs/x/one"]);
        };
        let nothing = |_: &Records| {};
        type Case<'a> = (&'a dyn Fn(&Records), usize, &'a [&'a str]);
        let cases: [Case<'_>; 4] = [
            (&nothing, 1, &["main", "new"]),
            (&another_command, 2, &["main", "new", "their"]),
            (&a_fetch, 2, &["main", "new", "their"]),
            (&its_branch_is_made, 2, &["lost", "main", "new"]),
        ];
        for (n, (meanwhile, looks, held)) in cases.into_iter().enumerate() {
            let records = Records::made();
            records.stand(HERE, HERE, &["gone", "lost", "main"]);
            records.stand(COPY, HERE, &["gone", "main"]);
            let once = |look| {
                if look == 0 {
                    meanwhile(&records);
                }
            };
            assert_eq!(records.makes_new(&once).unwrap(), looks, "case {n}");
            assert_eq!(records.held(HERE), held, "case {n}");
            assert!(records.weave.stands("a", "refs/heads/new").is_some());
        }
    }

    #[test]
    fn a_plan_refused_for_its_branch_leaves_the_records_too() {
        let records = Records::made();
        records.stand(HERE, HERE, &["gone", "main"]);
        let somebody_moves_it = |look: usize| {
            let to = ["refs/x/two", "refs/x/three"][look];
            records.git(&["update-ref", "refs/heads/new", to]);
        };

        let why = records.makes_new(&somebody_moves_it);

        assert!(matches!(why, Err(NotWritten::Moved(_))), "{why:?}");
        assert_eq!(records.held(HERE), ["gone", "main"]);
    }

    #[test]
    fn a_plan_moves_the_records_only_where_they_change_or_a_branch_is_made() {
        let records = Records::made();
        let led = |unchanged| {
            let to = RecordsTo {
                writes: vec![declared("feat/x")],
                drops: Vec::new(),
                unchanged,
            };
            let written = records.writes(&to, &|_, _| {}).unwrap();
            written.map(|written| written.began.map(|began| began.to_string()))
        };
        let started = "records branch started".to_owned();
        assert_eq!(led(Unchanged::Skip), Some(Some(started)));
        assert_eq!(records.held(HERE), [entry_path("feat/x")]);
        assert_eq!(led(Unchanged::Skip), None);
        assert_eq!(led(Unchanged::Commit), Some(None));
    }
}
