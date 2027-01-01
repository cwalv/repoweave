//! A lock of git's kind that a run laid and died over, and those it must not
//! be taken for.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::liveness::{body_of, host};
    use crate::path_spelling::resolve;
    use crate::vcs::{project_vcs, AtPlace, Look};
    use crate::writer::entry::Needs;

    const NO_ENTRYS: &str = "0000000000001-0badcafe";

    /// The locks on the indexes of a linked checkout and of a clone itself, and on
    /// a config.
    const LOCKS: [(&str, &str); 3] = [
        ("a", "worktrees/member/index.lock"),
        ("b", "index.lock"),
        ("a", "config.lock"),
    ];

    fn locks(weave: &Weave) -> [PathBuf; 3] {
        LOCKS.map(|(clone, lock)| weave.store(clone).0.join(lock))
    }

    pub(in super::super) fn plan(weave: &Weave) -> Plan {
        weave.plan(|draft| {
            weave.sample(&[Kind::Checkout, Kind::Config], draft);
            weave.brings_clone(draft, "b", "two", Otherwise::default());
        })
    }

    fn only_end_what_is_open(weave: &Weave) {
        let stores = ["a", "b"].map(|clone| resolve(&weave.store(clone).0).unwrap());
        let needs = Needs {
            weave: false,
            stores: stores.into(),
        };
        weave.writer().end_open_in(&needs).unwrap();
    }

    fn checkouts(weave: &Weave) -> [PathBuf; 2] {
        [weave.member().0, weave.dir.join("b")]
    }

    /// What a look at the checkouts, and one at the clones, says is in use.
    fn in_use(weave: &Weave) -> Vec<String> {
        let vcs = project_vcs();
        let views = crate::views::Views::new();
        let busy = checkouts(weave).into_iter().filter_map(|at| {
            let view = views.checkout(&*vcs, &at).unwrap();
            view.busy.as_ref().map(|busy| format!("{busy:?}"))
        });
        let clones = ["a", "b"].into_iter().filter_map(|clone| {
            let looks = weave.writer().untouched;
            match looks
                .clone_at(
                    &weave.dir.join(clone),
                    Look::Puts,
                    &Default::default(),
                    &Default::default(),
                )
                .unwrap()
            {
                AtPlace::Clone(_) => None,
                other => Some(format!("{other:?}")),
            }
        });
        busy.chain(clones).collect()
    }

    #[test]
    fn a_checkout_is_free_once_what_a_killed_run_left_open_is_ended() {
        in_files(|template| {
            let left = [0; 2].map(AtomicUsize::new);
            let stopped = until_through(|n| {
                let dir = crate::tempdir().unwrap();
                let case = Case::of(template, dir.path(), LOCKED, Dies::Rwv);
                if !case.killed(Deed::Write, n) {
                    return false;
                }
                case.wait_for_git();
                let weave = &case.weave;
                let stores = ["a", "b"].map(|clone| weave.store(clone).0);
                let named = weave
                    .writer()
                    .left_locked(stores.iter().map(PathBuf::as_path));
                let is_left = |lock: &PathBuf| lock.exists() && weave.entry_files().is_empty();
                assert_eq!(!named.is_empty(), locks(weave).iter().any(is_left), "{n}");
                if weave.entry_files().is_empty() {
                    for (left, lock) in left.iter().zip(locks(weave)) {
                        left.fetch_add(usize::from(lock.exists()), Ordering::SeqCst);
                    }
                }
                only_end_what_is_open(weave);
                assert_eq!(in_use(weave), Vec::<String>::new(), "effect {n}");
                for at in checkouts(weave) {
                    git(&at, &["status"]);
                    std::fs::write(at.join("theirs"), "theirs").unwrap();
                    git(&at, &["add", "theirs"]);
                    git(&at, &["commit", "-q", "-m", "theirs"]);
                }
                true
            });
            assert!(stopped > 20, "{stopped} effects");
            let left = left.map(AtomicUsize::into_inner);
            assert!(left.iter().all(|left| *left > 0), "{left:?}");
        });
    }

    #[test]
    fn a_lock_goes_only_where_the_run_that_laid_it_is_gone_from_this_host() {
        let mut gone = crate::test_env::command("true").spawn().unwrap();
        gone.wait().unwrap();
        let ours = |process: String| format!("rwv {NO_ENTRYS}\n{process}");
        in_files(|template| {
            for (text, goes) in [
                (String::new(), false),
                (ours(body_of(std::process::id(), &host())), false),
                (ours(body_of(gone.id(), "another-host")), false),
                (ours(body_of(gone.id(), &host())), true),
            ] {
                for n in 0..LOCKS.len() {
                    let dir = crate::tempdir().unwrap();
                    let weave = template.copied(&dir.path().join("weave"));
                    let lock = &locks(&weave)[n];
                    let at = format!("{text:?} in {}", lock.display());
                    std::fs::write(lock, &text).unwrap();
                    only_end_what_is_open(&weave);
                    assert_eq!(lock.exists(), !goes, "{at}");
                    assert_eq!(in_use(&weave).is_empty(), goes, "{at}");
                    let went = weave.writer().write(&plan(&weave), &weave.typed("write"));
                    if goes {
                        went.this.unwrap();
                        continue;
                    }
                    let why = went.this.unwrap_err().to_string();
                    let whose = match text.is_empty() {
                        true => "which can be removed",
                        false => "of another rwv command",
                    };
                    let said = format!("{} stands there, {whose}", lock.display());
                    assert!(why.contains(&said), "{at}: {why}");
                    assert_eq!(std::fs::read_to_string(lock).unwrap(), text, "{at}");
                }
            }
        });
    }
}
