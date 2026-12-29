//! A run that was killed while it wrote `rwv.toml`. Whoever comes next finds
//! that file missing, and has to end the run before it reads it.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::manifest::Manifest;
    use crate::plan::{Bytes, Content};
    use crate::state_file::StateFile;
    use crate::vcs::{RawRefName, WriteBit};
    use crate::whose::change::{BranchAt, CheckoutAt, PathAt, Region, RegionAt, StoreAt};
    use crate::workspace::{project_dir, WorkspaceContext};
    use crate::writer::entry::Needs;

    const SIDES: [&str; 2] = [
        "history = \"merge\"\n\n[repositories]\n",
        "history = \"linear\"\n\n[repositories]\n",
    ];
    /// The workspaces, and how lines end in each.
    const PLACES: [(&str, &str); 2] = [(".", "\n"), ("seat", "\r\n")];
    const WAYS: [&str; 3] = ["checkout", "file", "region"];

    /// The project of a weave and its checkout in the workspace at `place`.
    struct Project {
        at: CheckoutAt,
        store: StoreAt,
        ends: &'static str,
    }

    impl Project {
        /// Made where it isn't there yet.
        fn of(weave: &Weave, place: &str) -> Self {
            let first = weave.dir.join("projects/p");
            if !first.exists() {
                make(weave, &first);
            }
            let (_, ends) = PLACES.into_iter().find(|(at, _)| *at == place).unwrap();
            Self {
                ends,
                at: CheckoutAt(weave.dir.join(place).join("projects/p")),
                store: StoreAt(first.join(".git")),
            }
        }

        /// The text of a side as it lies in this checkout.
        fn shown(&self, side: usize) -> String {
            SIDES[side].replace('\n', self.ends)
        }

        fn stands(&self) -> [String; 3] {
            [
                std::fs::read_to_string(self.at.0.join(Manifest::FILE_NAME)).unwrap(),
                git(&self.at.0, &["log", "-1", "--format=%s"]),
                git(&self.at.0, &["status", "--porcelain", "--ignored"]),
            ]
        }

        /// The folders aside in the checkout and in the store, both of its git
        /// directories included.
        fn asides(&self) -> Vec<PathBuf> {
            let store = &self.store.0;
            let folders = [&self.at.0, store, &store.join("worktrees/p")];
            let all = folders.map(std::fs::read_dir).into_iter().flatten();
            let mut all: Vec<_> = all.flatten().map(|entry| entry.unwrap().path()).collect();
            all.retain(|at| {
                at.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".rwv-")
            });
            all
        }
    }

    fn make(weave: &Weave, first: &Path) {
        std::fs::create_dir_all(first).unwrap();
        std::fs::create_dir_all(weave.dir.join("seat/projects")).unwrap();
        let active = StateFile::ActiveProject.in_dir(&weave.dir);
        active.publish(b"p\n").unwrap();
        let args = ["init", "-q", "--initial-branch=main", "--template="];
        git(first, &args);
        crate::git::LineEndings::Verbatim.pin(first);
        for (text, name) in SIDES.iter().zip(["before", "after"]) {
            std::fs::write(first.join(Manifest::FILE_NAME), text).unwrap();
            git(first, &["add", "."]);
            git(first, &["commit", "-q", "-m", name]);
            git(first, &["tag", name]);
        }
        git(first, &["reset", "-q", "--hard", "before"]);
        let seat = weave.dir.join("seat/projects/p");
        let add = [
            "worktree",
            "add",
            "-q",
            "-b",
            "seat",
            seat.to_str().unwrap(),
        ];
        git(first, &add);
        git(first, &["config", "extensions.worktreeConfig", "true"]);
        git(&seat, &["config", "--worktree", "core.autocrlf", "true"]);
        git(&seat, &["rm", "-q", "--cached", Manifest::FILE_NAME]);
        git(&seat, &["reset", "-q", "--hard"]);
    }

    pub(in super::super) const NAMED: &str = "rwv.toml ";

    /// The plan that brings the new `rwv.toml` by a way to a place, as `name` says.
    pub(in super::super) fn plan(weave: &Weave, name: &str) -> Plan {
        let (way, place) = name.split_once(' ').unwrap();
        let project = Project::of(weave, place);
        let bytes = |text: &str| Bytes(text.as_bytes().to_vec());
        let file = PathAt {
            checkout: project.at.clone(),
            path: Manifest::FILE_NAME.into(),
        };
        weave.plan(|draft| match way {
            "checkout" => {
                let branch = BranchAt {
                    store: project.store.clone(),
                    branch: RawRefName::new(if place == "." { "main" } else { "seat" }),
                };
                let to = CommitId::parse(&git(&project.at.0, &["rev-parse", "after"])).unwrap();
                draft.brings(project.at.clone(), branch, to, WriteBit::Writable, &[]);
            }
            "file" => {
                let to = Content::Text(bytes(&project.shown(1)));
                draft.writes(FileAt::InCheckout(file.clone()), Some(to));
            }
            "region" => {
                let region = RegionAt {
                    file: file.clone(),
                    region: Region::Managed("history".to_owned()),
                };
                let [from, to] = [0, 1].map(|side| project.shown(side));
                let line = |side: &str| bytes(side.split_inclusive('\n').next().unwrap());
                draft.region(region, vec![(line(&from), line(&to))]);
            }
            other => panic!("{other}"),
        })
    }

    /// End what stands open with what is known in `workspace` before `rwv.toml`
    /// is read: the root, and the project's store.
    fn ended_from(weave: &Weave, workspace: &Path) -> Vec<Ended> {
        let found = WorkspaceContext::resolve_invocation(&workspace.join("in"), None).unwrap();
        let project = found.require_bound_project().unwrap();
        let project = project_dir(found.active_root().as_path(), project);
        let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        let store = PathBuf::from(git(&project, &args));
        let needs = Needs {
            weave: true,
            stores: [crate::path_spelling::resolve(&store).unwrap()].into(),
        };
        let writer = Writer {
            root: found.weave_root(),
            ..weave.writer()
        };
        writer.end_open_in(&needs).unwrap()
    }

    #[test]
    fn a_run_that_left_no_rwv_toml_is_ended_before_anybody_reads_it() {
        in_files(|template| {
            for (way, place) in WAYS
                .iter()
                .flat_map(|way| PLACES.map(|(place, _)| (way, place)))
            {
                let plan = format!("{NAMED}{way} {place}");
                let missing = AtomicUsize::new(0);
                until_through(|n| {
                    let dir = crate::tempdir().unwrap();
                    let case = Case::of(template, dir.path(), &plan, Dies::Rwv);
                    let project = Project::of(&case.weave, place);
                    let file = project.at.0.join(Manifest::FILE_NAME);
                    let at = format!("{plan}, effect {n}");
                    if !case.killed(Deed::Write, n) {
                        assert_eq!(project.stands()[0], project.shown(1), "{at}");
                        return false;
                    }
                    let open = case.weave.entry_files().len();
                    match std::fs::read_to_string(&file) {
                        Ok(text) => {
                            assert!(
                                [0, 1].map(|side| project.shown(side)).contains(&text),
                                "{at}: {text}"
                            )
                        }
                        Err(_) => {
                            assert_eq!(open, 1, "{at}");
                            missing.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                    let stood = (open == 0).then(|| project.stands());
                    // The next command may be typed in either.
                    let from = case.weave.dir.join(PLACES[n % 2].0);
                    let ended = ended_from(&case.weave, &from);
                    assert_eq!(ended.len(), open, "{at}");
                    Manifest::from_path(&file).unwrap();
                    let (subject, status) = match *way {
                        "checkout" => ("after", ""),
                        _ => ("before", "M rwv.toml"),
                    };
                    if let Some(stood) = stood {
                        assert_eq!(project.stands(), stood, "{at}");
                        return true;
                    }
                    assert_eq!(
                        project.stands(),
                        [&project.shown(1), subject, status],
                        "{at}"
                    );
                    assert_eq!(project.asides(), Vec::<PathBuf>::new(), "{at}");
                    assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new(), "{at}");
                    true
                });
                assert!(missing.into_inner() > 0, "{plan} never left it missing");
            }
        });
    }
}
