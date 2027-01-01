//! A member's clone, brought aside and put in its place by a plan of its own.

use crate::address::hidden;
use crate::brought::Brought;
use crate::manifest::{LockEntry, RepoEntry, RepoPath, SubmoduleRecursion};
use crate::registry::resolve_to_clone_info;
use crate::settle::{role_held, settle};
use crate::share::fetch_submodules;
use crate::update::{birth_point, born_line};
use crate::vcs::{vcs_for, CloneCheckout, PinOutcome, RawRefName, Upstream, Vcs};
use crate::whose::change::{CheckoutAt, StoreAt};
use crate::workspace::WeaveRoot;
use crate::writer::effects::Watch;
use crate::writer::Typed;
use anyhow::Context;
use std::path::Path;
use std::sync::Mutex;

/// Looks on as a clone of the named kind is put in its place, for a test to stop it
/// there.
pub(crate) struct Puts(pub(crate) &'static str);

impl Watch for Puts {
    fn before(&self, n: usize, _: &str, _: &[u32]) {
        crate::test_pause::point(&format!("{}-effect-{n}", self.0));
    }

    fn after(&self, _: usize) {}
}

/// The clones that one command brings, which its threads share.
pub(crate) struct Clones {
    typed: Typed,
    /// The verb sees to submodules once the clones are there, and names then what one
    /// still lacks.
    pub(crate) has_submodules_follow: bool,
    /// Clones come side by side, and are put in their places one after the other.
    turn: Mutex<()>,
}

impl Clones {
    /// Of the weave at `primary`, for the verb that was `typed` with its arguments.
    pub(crate) fn of(primary: &Path, (verb, args): (&str, &[String])) -> Self {
        Self {
            typed: Typed {
                verb: verb.to_owned(),
                args: args.to_vec(),
                workspace: primary.to_path_buf(),
                kept_in: None,
                takes_back: None,
                goes_on_from: None,
            },
            has_submodules_follow: false,
            turn: Mutex::new(()),
        }
    }

    /// Clone `member` to `place`, where nothing stands: on its declared branch, at
    /// the pin of `birth` where the clone has that, else at the branch's tip. What
    /// became of the pin is given back. After an error nothing of the clone is left.
    pub(crate) fn brings(
        &self,
        member: &RepoPath,
        entry: &RepoEntry,
        birth: Option<&LockEntry>,
        place: &Path,
        says: &dyn Fn(&str),
    ) -> anyhow::Result<PinOutcome> {
        let vcs = vcs_for(entry.vcs_type);
        let vcs = vcs.as_ref();
        let url = resolve_to_clone_info(&entry.url);
        let url = url.with_context(|| member.to_string())?.url;
        let (verb, shown) = (&self.typed.verb, hidden(url.as_str()));
        let role = entry.role;
        says(&format!(
            "rwv {verb}: cloning {member} from {shown} (role: {role})"
        ));
        let bring = || -> anyhow::Result<(Brought, PinOutcome)> {
            let aside = Brought::beside(&self.typed.workspace, place)?;
            let (at, views) = (aside.at(), aside.views());
            let remote = vcs.clone_repo(&url, at, CloneCheckout::Unborn)?;
            let (start, pin) = birth_point(vcs, views, at, &remote, entry, birth)?;
            let branch = RawRefName::new(entry.branch.local_counterpart().as_str());
            vcs.checks_out_aside(at, &branch, &start)?;
            let upstream = Upstream {
                remote,
                branch: RawRefName::new(entry.branch.on_remote().branch()),
            };
            views.store_write(vcs, at, |store, _| {
                Ok(((), store.set_takes_in_from(&branch, None, Some(&upstream))?))
            })?;
            if entry.recurse_submodules != SubmoduleRecursion::Skip {
                let prefix = format!("rwv {verb}: ");
                let fetched = fetch_submodules(vcs, views, at, role);
                match self.has_submodules_follow {
                    true => fetched.report_fetched(&prefix, member),
                    false => fetched.report(&prefix, member),
                }
            }
            settle(vcs, at, role_held(place, role))?;
            Ok((aside, pin))
        };
        let came = bring().and_then(|(aside, pin)| self.puts(vcs, &aside, place).map(|()| pin));
        let pin = came.map_err(|why| {
            let branch = &entry.branch;
            let failed = format!("{member}: failed to materialize {shown} on branch '{branch}'");
            url.unsaid_in(why).context(failed)
        })?;
        says(&born_line(verb, member, entry, pin, birth));
        Ok(pin)
    }

    fn puts(&self, vcs: &dyn Vcs, aside: &Brought, place: &Path) -> anyhow::Result<()> {
        let _turn = self.turn.lock().unwrap_or_else(|e| e.into_inner());
        let root = WeaveRoot::of(&self.typed.workspace);
        let writer = crate::open_entries::writer(root, vcs, &Puts("member"));
        let typed = Typed {
            kept_in: Some(StoreAt(crate::git::store_path_in(place))),
            ..self.typed.clone()
        };
        let plan = crate::setter::written(&writer, &typed, &|_, draft| {
            draft.puts_clone(aside.at().to_path_buf(), CheckoutAt(place.to_path_buf()));
            Ok(())
        });
        plan.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{Role, SubmoduleRecursion, VcsType};
    use crate::writer::on_disk::sample::git;
    use std::path::PathBuf;

    struct Weave {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        origins: PathBuf,
    }

    /// What the calls said and what became of the pin.
    type Brought = (Vec<String>, anyhow::Result<PinOutcome>);

    impl Weave {
        fn made() -> Self {
            let tmp = crate::tempdir().unwrap();
            let (root, origins) = (tmp.path().join("ws"), tmp.path().join("origins"));
            let project = root.join("projects/demo");
            std::fs::create_dir_all(&project).unwrap();
            std::fs::create_dir_all(&origins).unwrap();
            git(&project, &["init", "-q", "-b", "main"]);
            let _tmp = tmp;
            Self {
                _tmp,
                root,
                origins,
            }
        }

        /// A repository with two commits on `main`, which are answered.
        fn origin(&self, name: &str) -> [String; 2] {
            let dir = self.origins.join(name);
            std::fs::create_dir(&dir).unwrap();
            git(&dir, &["init", "-q", "-b", "main"]);
            ["one\n", "two\n"].map(|text| {
                std::fs::write(dir.join("file"), text).unwrap();
                git(&dir, &["add", "-A"]);
                git(&dir, &["commit", "-q", "-m", text]);
                git(&dir, &["rev-parse", "HEAD"])
            })
        }

        fn url(&self, name: &str) -> String {
            crate::path_spelling::mint_file_url(self.origins.join(name).to_str().unwrap())
        }

        fn entry(&self, name: &str, role: Role) -> RepoEntry {
            RepoEntry {
                vcs_type: VcsType::Git,
                url: self.url(name).parse().unwrap(),
                branch: crate::vcs::TrackingRef::parse(RawRefName::new("main")).unwrap(),
                role,
                recurse_submodules: SubmoduleRecursion::Skip,
                history: None,
            }
        }

        fn pinned(&self, entry: &RepoEntry, commit: &str) -> LockEntry {
            LockEntry {
                vcs_type: entry.vcs_type,
                url: entry.url.clone(),
                version: crate::vcs::CommitId::parse(commit).unwrap(),
            }
        }

        fn clones(&self) -> Clones {
            Clones::of(&self.root, ("clone", &[]))
        }

        fn place(&self, name: &str) -> PathBuf {
            self.root.join("local/acme").join(name)
        }

        fn brings(&self, name: &str, entry: &RepoEntry, birth: Option<&LockEntry>) -> Brought {
            let said = std::cell::RefCell::default();
            let says = |line: &str| Vec::push(&mut said.borrow_mut(), line.to_owned());
            let member = RepoPath::new(format!("local/acme/{name}")).unwrap();
            let place = self.place(name);
            let clones = self.clones();
            let came = clones.brings(&member, entry, birth, &place, &says);
            (said.into_inner(), came)
        }

        fn brought_folders(&self) -> usize {
            let below = [self.root.clone(), self.root.join("local/acme")];
            let below = below.iter().filter_map(|dir| std::fs::read_dir(dir).ok());
            let names = below.flatten().map(|it| it.unwrap().file_name());
            names
                .filter(|name| name.to_string_lossy().starts_with(".rwv-brought-"))
                .count()
        }
    }

    #[test]
    fn a_clone_stands_on_its_branch_at_the_pin_that_is_older_than_the_tip() {
        let weave = Weave::made();
        let [old, tip] = weave.origin("lib");
        let entry = weave.entry("lib", Role::Owned);
        let pin = weave.pinned(&entry, &old);

        let (said, pin) = weave.brings("lib", &entry, Some(&pin));

        assert_eq!(pin.unwrap(), PinOutcome::Reached);
        let lib = weave.place("lib");
        let at = |rev: &str| git(&lib, &["rev-parse", rev]);
        assert_eq!([at("HEAD"), at("main@{upstream}")], [old.clone(), tip]);
        assert_eq!(git(&lib, &["symbolic-ref", "HEAD"]), "refs/heads/main");
        assert_eq!(git(&lib, &["status", "--porcelain"]), "");
        let file = std::fs::read_to_string(lib.join("file")).unwrap();
        assert_eq!(file.replace("\r\n", "\n"), "one\n");
        assert_eq!(weave.brought_folders(), 0);
        let last = format!("rwv clone: cloned local/acme/lib onto main at {old}");
        assert_eq!(said.last(), Some(&last), "{said:?}");
    }

    #[test]
    fn a_pin_that_nobody_has_or_that_is_not_there_leaves_the_clone_at_the_tip() {
        let weave = Weave::made();
        let [_, tip] = weave.origin("lib");
        weave.origin("other");
        let lib = weave.entry("lib", Role::Owned);
        let nowhere = weave.pinned(&lib, &"1".repeat(40));

        let (_, unreachable) = weave.brings("lib", &lib, Some(&nowhere));
        let (_, none) = weave.brings("other", &weave.entry("other", Role::Owned), None);

        assert_eq!(unreachable.unwrap(), PinOutcome::Unreachable);
        assert_eq!(none.unwrap(), PinOutcome::None);
        assert_eq!(git(&weave.place("lib"), &["rev-parse", "HEAD"]), tip);
    }

    #[test]
    fn the_files_of_a_reference_are_read_only_in_its_place() {
        let weave = Weave::made();
        weave.origin("docs");
        weave.origin("lib");
        for (name, role) in [("docs", Role::Reference), ("lib", Role::Owned)] {
            weave
                .brings(name, &weave.entry(name, role), None)
                .1
                .unwrap();
        }
        let is_read_only = |name: &str| {
            let file = weave.place(name).join("file");
            file.metadata().unwrap().permissions().readonly()
        };
        assert_eq!(["docs", "lib"].map(is_read_only), [true, false]);
    }

    #[test]
    fn a_member_that_nobody_gives_leaves_nothing() {
        let weave = Weave::made();
        let (_, came) = weave.brings("gone", &weave.entry("gone", Role::Owned), None);

        let why = format!("{:#}", came.unwrap_err());
        let failed = "local/acme/gone: failed to materialize ";
        assert!(why.starts_with(failed), "{why}");
        assert!(!weave.place("gone").exists());
        assert_eq!(weave.brought_folders(), 0);
    }

    #[test]
    fn what_came_to_stand_in_the_place_stays_and_the_clone_goes() {
        let weave = Weave::made();
        weave.origin("lib");
        let place = weave.place("lib");
        std::fs::create_dir_all(&place).unwrap();
        std::fs::write(place.join("mine"), "mine\n").unwrap();

        let (_, came) = weave.brings("lib", &weave.entry("lib", Role::Owned), None);

        let why = format!("{:#}", came.unwrap_err());
        assert!(why.contains("something stands at"), "{why}");
        let left = std::fs::read_dir(&place).unwrap().count();
        assert_eq!((left, weave.brought_folders()), (1, 0));
    }

    #[test]
    fn clones_that_come_at_once_are_all_put_in_their_places() {
        const NAMES: [&str; 6] = ["a", "b", "c", "d", "e", "f"];
        let weave = Weave::made();
        for name in NAMES {
            weave.origin(name);
        }
        let clones = weave.clones();

        std::thread::scope(|all| {
            for name in NAMES {
                let (entry, clones) = (weave.entry(name, Role::Owned), &clones);
                let place = weave.place(name);
                all.spawn(move || {
                    let member = RepoPath::new(format!("local/acme/{name}")).unwrap();
                    let came = clones.brings(&member, &entry, None, &place, &|_| {});
                    came.unwrap();
                });
            }
        });

        for name in NAMES {
            assert!(weave.place(name).join("file").is_file(), "{name}");
        }
        assert_eq!(weave.brought_folders(), 0);
    }
}
